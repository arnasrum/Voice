use super::*;

#[tokio::test]
async fn signup_consumes_the_invite() {
    let Some(store) = test_store().await else {
        return;
    };
    let invite = unique_code();
    let username = unique_name("isha");
    let display = unique_name("Isha");
    store.create_invite(&digest(&invite), 24).await.unwrap();
    assert!(
        signup(&store, &invite, &unique_code(), &username, &display)
            .await
            .is_ok()
    );
    let reused = signup(
        &store,
        &invite,
        &unique_code(),
        &unique_name("other"),
        &unique_name("Other"),
    )
    .await;
    assert!(matches!(reused, Err(SignupError::InviteUnusable)));
}

#[tokio::test]
async fn rejected_signup_leaves_the_invite_usable() {
    let Some(store) = test_store().await else {
        return;
    };
    let first = unique_code();
    let second = unique_code();
    let username = unique_name("misha");
    store.create_invite(&digest(&first), 24).await.unwrap();
    store.create_invite(&digest(&second), 24).await.unwrap();
    assert!(
        signup(
            &store,
            &first,
            &unique_code(),
            &username,
            &unique_name("Misha")
        )
        .await
        .is_ok()
    );
    let duplicate = signup(
        &store,
        &second,
        &unique_code(),
        &username.to_uppercase(),
        &unique_name("Other"),
    )
    .await;
    assert!(matches!(duplicate, Err(SignupError::UsernameTaken)));
    assert!(
        signup(
            &store,
            &second,
            &unique_code(),
            &unique_name("other"),
            &unique_name("OtherTwo")
        )
        .await
        .is_ok()
    );
}

#[tokio::test]
async fn sessions_coexist_with_the_installation_token() {
    let Some(store) = test_store().await else {
        return;
    };
    let invite = unique_code();
    let installation = unique_code();
    let username = unique_name("sessionuser");
    store.create_invite(&digest(&invite), 24).await.unwrap();
    let created = signup(
        &store,
        &invite,
        &installation,
        &username,
        &unique_name("SessionUser"),
    )
    .await;
    let created = created.ok().expect("signup succeeds");
    let (membership_id, _, _) = store
        .password_account(&key(&username))
        .await
        .unwrap()
        .expect("account exists");
    assert_eq!(created.membership.id, membership_id.to_string());

    let second_installation = unique_code();
    assert!(
        store
            .create_session(&digest(&second_installation), membership_id, None)
            .await
            .unwrap()
    );
    for token in [&installation, &second_installation] {
        let access = store.home(&digest(token)).await.unwrap();
        assert!(matches!(
            &access,
            super::MembershipAccess::Active(contents)
                if contents.membership.id == membership_id.to_string()
        ));
    }
    assert!(
        !store
            .create_session(&digest(&second_installation), uuid::Uuid::new_v4(), None)
            .await
            .unwrap()
    );
    assert!(
        !store
            .create_session(&digest(&installation), uuid::Uuid::new_v4(), None)
            .await
            .unwrap(),
        "an installation token bound to another membership cannot become its session"
    );

    let invite = unique_code();
    store.create_invite(&digest(&invite), 24).await.unwrap();
    let bound = signup(
        &store,
        &invite,
        &second_installation,
        &unique_name("bounduser"),
        &unique_name("BoundUser"),
    )
    .await;
    assert!(matches!(bound, Err(SignupError::TokenInUse)));
    assert!(
        signup(
            &store,
            &invite,
            &unique_code(),
            &unique_name("bounduser"),
            &unique_name("BoundUser")
        )
        .await
        .is_ok(),
        "the invite stays usable after a token-bound rejection"
    );
}

#[tokio::test]
async fn signup_rejects_bound_token_and_concurrent_username_conflicts() {
    let Some(store) = test_store().await else {
        return;
    };
    let invite = unique_code();
    let installation = unique_code();
    store.create_invite(&digest(&invite), 24).await.unwrap();
    assert!(
        signup(
            &store,
            &invite,
            &installation,
            &unique_name("boundmember"),
            &unique_name("BoundMember")
        )
        .await
        .is_ok()
    );
    let second_invite = unique_code();
    store
        .create_invite(&digest(&second_invite), 24)
        .await
        .unwrap();
    let reuse = signup(
        &store,
        &second_invite,
        &installation,
        &unique_name("reuse"),
        &unique_name("Reuse"),
    )
    .await;
    assert!(matches!(reuse, Err(SignupError::TokenInUse)));

    let username = unique_name("raceuser");
    let mut invites = Vec::new();
    for _ in 0..12 {
        let invite = unique_code();
        store.create_invite(&digest(&invite), 24).await.unwrap();
        invites.push(invite);
    }
    let results = futures_util::future::join_all(invites.into_iter().map(|invite| {
        let store = &store;
        let username = username.clone();
        async move {
            signup(
                store,
                &invite,
                &unique_code(),
                &username,
                &unique_name("Race"),
            )
            .await
        }
    }))
    .await;
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    for result in results {
        if let Err(error) = result {
            assert!(
                matches!(error, SignupError::UsernameTaken),
                "unexpected signup error"
            );
        }
    }
}

#[tokio::test]
async fn upgrade_preserves_identity_and_rejects_duplicates() {
    let Some(store) = test_store().await else {
        return;
    };
    async fn legacy_member(store: &Store, token: &str, display: &str) -> uuid::Uuid {
        let invite_id: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO invites (code_digest, expires_at)
                 VALUES ($1, statement_timestamp() + interval '1 day') RETURNING id",
        )
        .bind(digest(token).as_slice())
        .fetch_one(&store.0)
        .await
        .unwrap();
        sqlx::query_scalar(
            "INSERT INTO memberships (invite_id, token_digest, display_name, display_name_key)
                 VALUES ($1, $2, $3, $4) RETURNING id",
        )
        .bind(invite_id)
        .bind(digest(token).as_slice())
        .bind(display)
        .bind(key(display))
        .fetch_one(&store.0)
        .await
        .unwrap()
    }
    let display = unique_name("Legacy");
    let id = legacy_member(&store, &unique_code(), &display).await;
    let channel_id: uuid::Uuid =
        sqlx::query_scalar("SELECT id FROM channels WHERE kind = 'text' ORDER BY id LIMIT 1")
            .fetch_one(&store.0)
            .await
            .unwrap();
    sqlx::query(
        "INSERT INTO text_messages (channel_id, author_id, author_name, body)
             VALUES ($1, $2, $3, 'before upgrade')",
    )
    .bind(channel_id)
    .bind(id)
    .bind(&display)
    .execute(&store.0)
    .await
    .unwrap();
    let username = unique_name("upgraded");
    let upgraded = store
        .upgrade_account(
            id,
            username.clone(),
            &key(&username),
            "$argon2id$hash".into(),
        )
        .await
        .unwrap();
    let super::UpgradeOutcome::Upgraded(member) = upgraded else {
        panic!("first upgrade succeeds");
    };
    assert_eq!(member.id, id.to_string());
    assert_eq!(member.username.as_deref(), Some(username.as_str()));

    let again = store
        .upgrade_account(
            id,
            unique_name("second"),
            &key("second-upgrade-unused"),
            "$argon2id$hash".into(),
        )
        .await
        .unwrap();
    assert!(matches!(again, super::UpgradeOutcome::AlreadyUpgraded));

    let other_display = unique_name("LegacyOther");
    let other = legacy_member(&store, &unique_code(), &other_display).await;
    let duplicate = store
        .upgrade_account(
            other,
            username.clone(),
            &key(&username),
            "$argon2id$hash".into(),
        )
        .await
        .unwrap();
    assert!(matches!(duplicate, super::UpgradeOutcome::UsernameTaken));
    assert!(
        store
            .username_taken(&key(&username), Some(id))
            .await
            .unwrap()
            == false
    );
    assert!(store.username_taken(&key(&username), None).await.unwrap());

    // Authorship and identity survive: a second installation signs in
    // after the upgrade and the pre-upgrade message keeps its author.
    let second_installation = unique_code();
    assert!(
        store
            .create_session(&digest(&second_installation), id, None)
            .await
            .unwrap()
    );
    let access = store.home(&digest(&second_installation)).await.unwrap();
    assert!(matches!(
        &access,
        super::MembershipAccess::Active(contents)
            if contents.membership.id == id.to_string()
                && contents.membership.display_name == display
                && contents.membership.username.as_deref() == Some(username.as_str())
    ));
    let author: (uuid::Uuid, String) = sqlx::query_as(
        "SELECT m.id, m.display_name FROM text_messages t
             JOIN memberships m ON m.id = t.author_id WHERE t.author_id = $1",
    )
    .bind(id)
    .fetch_one(&store.0)
    .await
    .unwrap();
    assert_eq!(author, (id, display.clone()));

    // A removed member's username stays reserved.
    let removed_display = unique_name("LegacyGone");
    let removed = legacy_member(&store, &unique_code(), &removed_display).await;
    let removed_username = unique_name("goneuser");
    let upgraded_removed = store
        .upgrade_account(
            removed,
            removed_username.clone(),
            &key(&removed_username),
            "$argon2id$hash".into(),
        )
        .await
        .unwrap();
    assert!(matches!(
        upgraded_removed,
        super::UpgradeOutcome::Upgraded(_)
    ));
    assert!(store.remove_member(removed).await.unwrap());
    let late_display = unique_name("LegacyLate");
    let late = legacy_member(&store, &unique_code(), &late_display).await;
    let duplicate_removed = store
        .upgrade_account(
            late,
            removed_username.clone(),
            &key(&removed_username),
            "$argon2id$hash".into(),
        )
        .await
        .unwrap();
    assert!(matches!(
        duplicate_removed,
        super::UpgradeOutcome::UsernameTaken
    ));

    assert!(store.remove_member(late).await.unwrap());
    let removed_upgrade = store
        .upgrade_account(
            late,
            unique_name("lateuser"),
            &key("lateuser-unused-key"),
            "$argon2id$hash".into(),
        )
        .await
        .unwrap();
    assert!(matches!(removed_upgrade, super::UpgradeOutcome::Removed));
}

#[tokio::test]
async fn password_reset_replaces_revokes_and_preserves_identity() {
    let Some(store) = test_store().await else {
        return;
    };
    let invite = unique_code();
    let installation = unique_code();
    let username = unique_name("resetuser");
    let display = unique_name("ResetUser");
    store.create_invite(&digest(&invite), 24).await.unwrap();
    assert!(
        signup(&store, &invite, &installation, &username, &display)
            .await
            .is_ok()
    );
    let (id, _, _) = store
        .password_account(&key(&username))
        .await
        .unwrap()
        .expect("account exists");
    let session_one = unique_code();
    let session_two = unique_code();
    for session in [&session_one, &session_two] {
        assert!(
            store
                .create_session(&digest(session), id, None)
                .await
                .unwrap()
        );
    }

    let wrong = store
        .reset_password(
            &key(&username),
            &digest(&unique_code()),
            "$argon2id$new-hash".into(),
            &digest(&unique_code()),
        )
        .await
        .unwrap();
    assert!(matches!(wrong, super::ResetOutcome::Invalid));

    let first_token = unique_code();
    assert!(
        store
            .issue_password_reset(id, &digest(&first_token), 1)
            .await
            .unwrap()
    );
    let resetting_session = unique_code();
    let reset = store
        .reset_password(
            &key(&username),
            &digest(&first_token),
            "$argon2id$new-hash".into(),
            &digest(&resetting_session),
        )
        .await
        .unwrap();
    match &reset {
        super::ResetOutcome::Reset(contents) => {
            assert_eq!(contents.membership.id, id.to_string());
            assert_eq!(contents.membership.display_name, display);
        }
        super::ResetOutcome::Invalid => panic!("valid reset token succeeds"),
    }
    for session in [&session_one, &session_two] {
        let access = store.home(&digest(session)).await.unwrap();
        assert!(matches!(access, super::MembershipAccess::Unknown));
    }
    let access = store.home(&digest(&resetting_session)).await.unwrap();
    assert!(matches!(
        &access,
        super::MembershipAccess::Active(contents)
            if contents.membership.id == id.to_string()
    ));
    let access = store.home(&digest(&installation)).await.unwrap();
    assert!(
        matches!(access, super::MembershipAccess::Unknown),
        "the original installation credential is revoked by the reset"
    );

    let reused = store
        .reset_password(
            &key(&username),
            &digest(&first_token),
            "$argon2id$another-hash".into(),
            &digest(&unique_code()),
        )
        .await
        .unwrap();
    assert!(matches!(reused, super::ResetOutcome::Invalid));

    let second_token = unique_code();
    let third_token = unique_code();
    assert!(
        store
            .issue_password_reset(id, &digest(&second_token), 1)
            .await
            .unwrap()
    );
    assert!(
        store
            .issue_password_reset(id, &digest(&third_token), 1)
            .await
            .unwrap()
    );
    let replaced = store
        .reset_password(
            &key(&username),
            &digest(&second_token),
            "$argon2id$another-hash".into(),
            &digest(&unique_code()),
        )
        .await
        .unwrap();
    assert!(matches!(replaced, super::ResetOutcome::Invalid));
    let replacement = store
        .reset_password(
            &key(&username),
            &digest(&third_token),
            "$argon2id$another-hash".into(),
            &digest(&unique_code()),
        )
        .await
        .unwrap();
    assert!(matches!(replacement, super::ResetOutcome::Reset(_)));

    let other_invite = unique_code();
    let other_username = unique_name("resetother");
    store
        .create_invite(&digest(&other_invite), 24)
        .await
        .unwrap();
    assert!(
        signup(
            &store,
            &other_invite,
            &unique_code(),
            &other_username,
            &unique_name("ResetOther")
        )
        .await
        .is_ok()
    );
    let (other_id, _, _) = store
        .password_account(&key(&other_username))
        .await
        .unwrap()
        .expect("other account exists");
    let other_token = unique_code();
    assert!(
        store
            .issue_password_reset(other_id, &digest(&other_token), 1)
            .await
            .unwrap()
    );
    let wrong_account = store
        .reset_password(
            &key(&username),
            &digest(&other_token),
            "$argon2id$wrong-account-hash".into(),
            &digest(&unique_code()),
        )
        .await
        .unwrap();
    assert!(matches!(wrong_account, super::ResetOutcome::Invalid));

    let expired_token = unique_code();
    assert!(
        store
            .issue_password_reset(id, &digest(&expired_token), 1)
            .await
            .unwrap()
    );
    sqlx::query(
        "UPDATE password_resets SET expires_at = statement_timestamp() - interval '1 minute'",
    )
    .execute(&store.0)
    .await
    .unwrap();
    let expired = store
        .reset_password(
            &key(&username),
            &digest(&expired_token),
            "$argon2id$expired-hash".into(),
            &digest(&unique_code()),
        )
        .await
        .unwrap();
    assert!(matches!(expired, super::ResetOutcome::Invalid));
}

#[tokio::test]
async fn display_name_change_updates_membership_and_authored_messages() {
    use voice_protocol::ChannelKind;
    let Some(store) = test_store().await else {
        return;
    };
    let a_token = unique_code();
    let b_token = unique_code();
    let a_username = unique_name("renuser");
    let b_username = unique_name("otheruser");
    let a_name = unique_name("Rename");
    let b_name = unique_name("Other");
    let invite = unique_code();
    store.create_invite(&digest(&invite), 24).await.unwrap();
    let a_home = signup(&store, &invite, &a_token, &a_username, &a_name)
        .await
        .ok()
        .expect("signup a");
    let a: uuid::Uuid = a_home.membership.id.parse().unwrap();
    let invite = unique_code();
    store.create_invite(&digest(&invite), 24).await.unwrap();
    let b_home = signup(&store, &invite, &b_token, &b_username, &b_name)
        .await
        .ok()
        .expect("signup b");
    let b: uuid::Uuid = b_home.membership.id.parse().unwrap();

    let channel = store
        .list_channels(ChannelKind::Text)
        .await
        .unwrap()
        .into_iter()
        .find(|channel| !channel.archived)
        .expect("text channel")
        .id;
    let send_id = uuid::Uuid::new_v4().to_string();
    store
        .send_text(
            a,
            &channel,
            &send_id,
            "before rename".into(),
            None,
            &[],
            &[],
            None,
        )
        .await
        .unwrap()
        .expect("text message sent");
    let ab = store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    let send_id = uuid::Uuid::new_v4().to_string();
    store
        .send_direct(
            a,
            &ab.id,
            &send_id,
            "dm before rename".into(),
            None,
            &[],
            None,
        )
        .await
        .unwrap()
        .expect("direct message sent");

    let renamed = unique_name("Renamed");
    assert!(matches!(
        store
            .change_display_name(a, renamed.clone(), &key(&renamed))
            .await
            .unwrap(),
        ChangeNameOutcome::Renamed
    ));
    let home = match store.home(&digest(&a_token)).await.unwrap() {
        MembershipAccess::Active(home) => home,
        _ => panic!("active home"),
    };
    assert_eq!(home.membership.id, a.to_string());
    assert_eq!(home.membership.display_name, renamed);
    assert_eq!(
        home.membership.username.as_deref(),
        Some(a_username.as_str())
    );
    assert_eq!(
        home.members
            .iter()
            .find(|member| member.id == a.to_string())
            .map(|member| member.display_name.as_str()),
        Some(renamed.as_str())
    );
    let text_author: String = sqlx::query_scalar(
        "SELECT author_name FROM text_messages WHERE author_id = $1 ORDER BY id DESC LIMIT 1",
    )
    .bind(a)
    .fetch_one(&store.0)
    .await
    .unwrap();
    assert_eq!(text_author, renamed);
    let dm_author: String = sqlx::query_scalar(
        "SELECT author_name FROM direct_messages WHERE author_id = $1 ORDER BY id DESC LIMIT 1",
    )
    .bind(a)
    .fetch_one(&store.0)
    .await
    .unwrap();
    assert_eq!(dm_author, renamed);
    let dm_list = store.direct_conversations(b, None).await.unwrap();
    let other = dm_list
        .iter()
        .find(|conversation| conversation.id == ab.id)
        .expect("conversation listed for b");
    assert_eq!(other.member.display_name, renamed);

    // Another active member's name (including case variants) is a conflict.
    let upper = b_name.to_uppercase();
    assert!(matches!(
        store
            .change_display_name(a, upper, &key(&b_name))
            .await
            .unwrap(),
        ChangeNameOutcome::NameTaken
    ));
    // Renaming to the member's own normalized name still succeeds.
    assert!(matches!(
        store
            .change_display_name(a, renamed.clone(), &key(&renamed))
            .await
            .unwrap(),
        ChangeNameOutcome::Renamed
    ));

    // Removed members cannot rename.
    assert!(store.remove_member(b).await.unwrap());
    let gone = unique_name("Gone");
    assert!(matches!(
        store
            .change_display_name(b, gone.clone(), &key(&gone))
            .await
            .unwrap(),
        ChangeNameOutcome::Removed
    ));
}
