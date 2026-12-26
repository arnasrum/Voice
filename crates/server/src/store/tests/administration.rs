use super::*;

#[tokio::test]
async fn admin_grant_revoke_and_require() {
    let Some(store) = test_store().await else {
        return;
    };
    let invite = unique_code();
    let username = unique_name("adminuser");
    let display = unique_name("AdminUser");
    store.create_invite(&digest(&invite), 24).await.unwrap();
    assert!(
        signup(&store, &invite, &unique_code(), &username, &display)
            .await
            .is_ok()
    );
    let (id, _, _) = store
        .password_account(&key(&username))
        .await
        .unwrap()
        .expect("account exists");
    assert!(!store.require_admin(id).await.unwrap());

    let not_admin = store
        .set_admin_by_username(&key(&username), false)
        .await
        .unwrap();
    assert!(matches!(not_admin, super::AdminOutcome::NotAdmin));

    assert!(matches!(
        store
            .set_admin_by_username(&key(&username), true)
            .await
            .unwrap(),
        super::AdminOutcome::Done
    ));
    assert!(store.require_admin(id).await.unwrap());

    assert!(matches!(
        store.set_admin_by_id(id, false).await.unwrap(),
        super::AdminOutcome::Done
    ));
    assert!(!store.require_admin(id).await.unwrap());

    // The host CLI grant recovers a server with no administrators.
    assert!(matches!(
        store
            .set_admin_by_username(&key(&username), true)
            .await
            .unwrap(),
        super::AdminOutcome::Done
    ));
    assert!(store.require_admin(id).await.unwrap());

    assert!(matches!(
        store
            .set_admin_by_username(&key(&unique_name("ghost")), true)
            .await
            .unwrap(),
        super::AdminOutcome::UnknownAccount
    ));

    let legacy_display = unique_name("LegacyNoAdmin");
    let legacy_id: uuid::Uuid = {
        let invite_id: uuid::Uuid = sqlx::query_scalar(
            "INSERT INTO invites (code_digest, expires_at)
                 VALUES ($1, statement_timestamp() + interval '1 day') RETURNING id",
        )
        .bind(digest(&unique_code()).as_slice())
        .fetch_one(&store.0)
        .await
        .unwrap();
        sqlx::query_scalar(
            "INSERT INTO memberships (invite_id, token_digest, display_name, display_name_key)
                 VALUES ($1, $2, $3, $4) RETURNING id",
        )
        .bind(invite_id)
        .bind(digest(&unique_code()).as_slice())
        .bind(&legacy_display)
        .bind(key(&legacy_display))
        .fetch_one(&store.0)
        .await
        .unwrap()
    };
    assert!(matches!(
        store.set_admin_by_id(legacy_id, true).await.unwrap(),
        super::AdminOutcome::NotAnAccount
    ));
    assert!(!store.require_admin(legacy_id).await.unwrap());
}

#[tokio::test]
async fn appearance_round_trip() {
    use super::MembershipAccess;
    use uuid::Uuid;
    use voice_protocol::ServerTheme;

    let Some(store) = test_store().await else {
        return;
    };
    // Server appearance is global to the shared test database; start clean.
    store.clear_server_icon().await.unwrap();
    store.clear_theme().await.unwrap();

    let invite = unique_code();
    let token = unique_code();
    let username = unique_name("lookuser");
    let display = unique_name("Look");
    store.create_invite(&digest(&invite), 24).await.unwrap();
    let created = match signup(&store, &invite, &token, &username, &display).await {
        Ok(created) => created,
        Err(_) => panic!("signup should succeed"),
    };
    let id: Uuid = created.membership.id.parse().unwrap();
    assert!(created.membership.avatar.is_none());
    let listed = created
        .members
        .iter()
        .find(|member| member.id == created.membership.id)
        .expect("self in members");
    assert!(listed.avatar.is_none());
    assert!(created.server_icon.is_none());
    assert!(created.theme.is_none());

    let hash = "a".repeat(64);
    assert!(
        store
            .set_avatar(id, b"fake-png-bytes", &hash)
            .await
            .unwrap()
    );
    assert_eq!(
        store.member_avatar(id).await.unwrap(),
        Some((b"fake-png-bytes".to_vec(), hash.clone()))
    );

    let theme = ServerTheme {
        accent: "#ff8800".to_owned(),
        background: "#101010".to_owned(),
        surface: "#202020".to_owned(),
        text: "#eeeeee".to_owned(),
    };
    store.set_theme(&theme).await.unwrap();
    let limits = voice_protocol::AttachmentSettings {
        upload_max_bytes: 2 * 1024 * 1024,
        storage_max_bytes: 4 * 1024 * 1024 * 1024,
        message_max_bytes: 8192,
    };
    store.set_attachment_settings(&limits).await.unwrap();
    assert_eq!(store.attachment_settings().await.unwrap(), Some(limits));
    store
        .set_server_icon(b"icon-bytes", &"b".repeat(64))
        .await
        .unwrap();

    let home = match store.home(&digest(&token)).await.unwrap() {
        MembershipAccess::Active(home) => home,
        _ => panic!("active home"),
    };
    let expected_avatar = format!("/v1/members/{id}/avatar?v={}", &hash[..16]);
    assert_eq!(
        home.membership.avatar.as_deref(),
        Some(expected_avatar.as_str())
    );
    assert_eq!(
        home.members
            .iter()
            .find(|member| member.id == home.membership.id)
            .and_then(|member| member.avatar.as_deref()),
        Some(expected_avatar.as_str())
    );
    assert_eq!(
        home.server_icon.as_deref(),
        Some("/v1/server-icon?v=bbbbbbbbbbbbbbbb")
    );
    assert_eq!(home.theme, Some(theme));

    assert!(store.clear_avatar(id).await.unwrap());
    assert!(store.member_avatar(id).await.unwrap().is_none());
    store.clear_server_icon().await.unwrap();
    store.clear_theme().await.unwrap();
    let home = match store.home(&digest(&token)).await.unwrap() {
        MembershipAccess::Active(home) => home,
        _ => panic!("active home"),
    };
    assert!(home.membership.avatar.is_none());
    assert!(home.server_icon.is_none());
    assert!(home.theme.is_none());

    // Removal hides the avatar from members and serving queries.
    assert!(
        store
            .set_avatar(id, b"fake-png-bytes", &hash)
            .await
            .unwrap()
    );
    assert!(store.remove_member(id).await.unwrap());
    assert!(store.member_avatar(id).await.unwrap().is_none());
    let stored: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT thumbnail FROM memberships WHERE id = $1")
            .bind(id)
            .fetch_one(&store.0)
            .await
            .unwrap();
    assert!(stored.is_none());
}
