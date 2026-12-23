use std::path::Path;

use super::*;

pub(super) const DRAFT_SAVE_DEBOUNCE: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InlineTriggerKind {
    Mention,
    Emote,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InlineTrigger {
    pub(super) kind: InlineTriggerKind,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) query: String,
}

fn token_start(prefix: &str) -> usize {
    prefix
        .char_indices()
        .rev()
        .find(|(_, character)| character.is_whitespace())
        .map_or(0, |(index, character)| index + character.len_utf8())
}

pub(super) fn detect_inline_trigger(text: &str, cursor: usize) -> Option<InlineTrigger> {
    if cursor > text.len() || !text.is_char_boundary(cursor) {
        return None;
    }
    let prefix = &text[..cursor];
    let start = token_start(prefix);
    let token = &prefix[start..];
    let suffix_next = text[cursor..].chars().next();
    if suffix_next.is_some_and(|character| !character.is_whitespace()) {
        return None;
    }
    if let Some(query) = token.strip_prefix('@') {
        if query.chars().count() > 64 || query.chars().any(|character| character == '@') {
            return None;
        }
        return Some(InlineTrigger {
            kind: InlineTriggerKind::Mention,
            start,
            end: cursor,
            query: query.to_owned(),
        });
    }
    if let Some(query) = token.strip_prefix(':') {
        if !query.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '-'
        }) {
            return None;
        }
        return Some(InlineTrigger {
            kind: InlineTriggerKind::Emote,
            start,
            end: cursor,
            query: query.to_owned(),
        });
    }
    None
}

pub(super) fn mention_options(
    members: &[Membership],
    self_id: &str,
    query: &str,
) -> Vec<MentionChip> {
    let query = query.trim().to_lowercase();
    members
        .iter()
        .filter(|member| member.id != self_id)
        .filter(|member| query.is_empty() || member.display_name.to_lowercase().contains(&query))
        .map(|member| MentionChip {
            id: member.id.clone(),
            display_name: member.display_name.clone(),
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum InlineEmoteOption {
    Builtin {
        name: &'static str,
        glyph: &'static str,
    },
    Custom {
        name: String,
        url: String,
    },
}

pub(super) fn inline_emote_options(emotes: &[Emote], query: &str) -> Vec<InlineEmoteOption> {
    let normalized = query.trim().trim_matches(':').to_ascii_lowercase();
    let mut options: Vec<InlineEmoteOption> = emotes
        .iter()
        .filter(|emote| normalized.is_empty() || emote.name.contains(&normalized))
        .map(|emote| InlineEmoteOption::Custom {
            name: emote.name.clone(),
            url: emote.url.clone(),
        })
        .collect();
    options.extend(
        super::emotes::BUILTIN_EMOJI
            .iter()
            .filter(|emoji| normalized.is_empty() || emoji.name.contains(&normalized))
            .map(|emoji| InlineEmoteOption::Builtin {
                name: emoji.name,
                glyph: emoji.glyph,
            }),
    );
    options
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DraftTarget<'a> {
    Channel(&'a str),
    Direct(&'a str),
}

pub(super) fn parse_draft_key(key: &str) -> Option<(&str, DraftTarget<'_>)> {
    let (origin, rest) = key.split_once('|')?;
    if origin.is_empty() || rest.is_empty() {
        return None;
    }
    if let Some(conversation_id) = rest.strip_prefix("dm|") {
        (!conversation_id.is_empty()).then_some((origin, DraftTarget::Direct(conversation_id)))
    } else {
        Some((origin, DraftTarget::Channel(rest)))
    }
}

pub(super) fn load_drafts(directory: &Path) -> HashMap<String, String> {
    if directory.as_os_str().is_empty() {
        return HashMap::new();
    }
    let loaded: HashMap<String, String> = std::fs::read(directory.join("drafts.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    loaded
        .into_iter()
        .filter(|(key, value)| !value.is_empty() && parse_draft_key(key).is_some())
        .collect()
}

pub(super) fn save_drafts(
    directory: &Path,
    drafts: &HashMap<String, String>,
) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    if directory.as_os_str().is_empty() {
        return Err(std::io::Error::other("No profile directory"));
    }
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    serde_json::to_writer(file.as_file_mut(), drafts)?;
    file.as_file().sync_all()?;
    file.persist(directory.join("drafts.json"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(id: &str, display_name: &str) -> Membership {
        Membership {
            id: id.to_owned(),
            display_name: display_name.to_owned(),
            username: None,
            is_admin: false,
            avatar: None,
        }
    }

    #[test]
    fn inline_triggers_require_word_start_and_supported_queries() {
        let mention = detect_inline_trigger("hello @bo", 9).unwrap();
        assert_eq!(mention.kind, InlineTriggerKind::Mention);
        assert_eq!((mention.start, mention.end), (6, 9));
        assert_eq!(mention.query, "bo");
        assert_eq!(detect_inline_trigger("@", 1).unwrap().query, "");
        assert!(detect_inline_trigger("mail me@example.com", 18).is_none());
        assert!(detect_inline_trigger("hello @bob world", 9).is_none());

        let emote = detect_inline_trigger("hi :par", 7).unwrap();
        assert_eq!(emote.kind, InlineTriggerKind::Emote);
        assert_eq!((emote.start, emote.end), (3, 7));
        assert_eq!(emote.query, "par");
        assert!(detect_inline_trigger("https://example.com", 19).is_none());
        assert!(detect_inline_trigger("12:30", 5).is_none());
        assert!(detect_inline_trigger(":party:", 7).is_none());
        assert!(detect_inline_trigger(":party: ", 8).is_none());
    }

    #[test]
    fn mention_filtering_excludes_self_and_matches_case_insensitively() {
        let members = [
            member("me", "Me"),
            member("bob", "Bob"),
            member("carol", "Carol"),
        ];
        assert_eq!(
            mention_options(&members, "me", "")
                .iter()
                .map(|chip| chip.id.as_str())
                .collect::<Vec<_>>(),
            vec!["bob", "carol"]
        );
        assert_eq!(
            mention_options(&members, "me", "RO")
                .iter()
                .map(|chip| chip.id.as_str())
                .collect::<Vec<_>>(),
            vec!["carol"]
        );
        assert!(mention_options(&members, "me", "nobody").is_empty());
    }

    #[test]
    fn inline_emote_filtering_combines_builtin_and_server_emotes() {
        let emotes = vec![Emote {
            id: "e1".into(),
            name: "party".into(),
            url: "/v1/emotes/e1?v=abcdef".into(),
        }];
        let all = inline_emote_options(&emotes, "");
        assert!(
            all.iter()
                .any(|option| matches!(option, InlineEmoteOption::Builtin { name: "smile", .. }))
        );
        assert!(all.iter().any(
            |option| matches!(option, InlineEmoteOption::Custom { name, .. } if name == "party")
        ));
        let custom = inline_emote_options(&emotes, "party");
        assert_eq!(
            custom,
            vec![InlineEmoteOption::Custom {
                name: "party".into(),
                url: "/v1/emotes/e1?v=abcdef".into(),
            }]
        );
        assert!(inline_emote_options(&emotes, "definitely-no-match").is_empty());
        assert!(
            inline_emote_options(&emotes, "food").is_empty(),
            "keyword-only matches must not appear as unknown name autocomplete"
        );
    }

    #[test]
    fn drafts_roundtrip_atomically_and_ignore_invalid_keys() {
        let dir = tempfile::tempdir().unwrap();
        let drafts = HashMap::from([
            ("https://v.example|general".to_owned(), "hello".to_owned()),
            (
                "https://v.example|dm|c-bob".to_owned(),
                "dm draft".to_owned(),
            ),
        ]);
        save_drafts(dir.path(), &drafts).unwrap();
        assert_eq!(load_drafts(dir.path()), drafts);
        std::fs::write(
            dir.path().join("drafts.json"),
            r#"{"https://v.example|general":"ok","bad":"x","https://v.example|empty":""}"#,
        )
        .unwrap();
        assert_eq!(
            load_drafts(dir.path()),
            HashMap::from([("https://v.example|general".to_owned(), "ok".to_owned())])
        );
        let mut parsed = Vec::new();
        for key in ["https://v.example|general", "https://v.example|dm|c-bob"] {
            parsed.push(parse_draft_key(key).unwrap());
        }
        assert_eq!(
            parsed,
            vec![
                ("https://v.example", DraftTarget::Channel("general")),
                ("https://v.example", DraftTarget::Direct("c-bob")),
            ]
        );
    }
}
