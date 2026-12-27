use super::ui::FocusRing as _;
use super::*;

pub(super) const MAX_EMOTE_BYTES: usize = 256 * 1024;

pub(super) struct BuiltinEmoji {
    pub(super) name: &'static str,
    pub(super) glyph: &'static str,
    pub(super) keywords: &'static str,
}

pub(super) const BUILTIN_EMOJI: &[BuiltinEmoji] = &[
    BuiltinEmoji {
        name: "smile",
        glyph: "😄",
        keywords: "happy grin face",
    },
    BuiltinEmoji {
        name: "grin",
        glyph: "😁",
        keywords: "happy teeth face",
    },
    BuiltinEmoji {
        name: "laugh",
        glyph: "😂",
        keywords: "joy tears lol",
    },
    BuiltinEmoji {
        name: "joy",
        glyph: "😂",
        keywords: "laugh tears lol",
    },
    BuiltinEmoji {
        name: "wink",
        glyph: "😉",
        keywords: "face flirt",
    },
    BuiltinEmoji {
        name: "blush",
        glyph: "😊",
        keywords: "smile shy happy",
    },
    BuiltinEmoji {
        name: "heart_eyes",
        glyph: "😍",
        keywords: "love crush",
    },
    BuiltinEmoji {
        name: "thinking",
        glyph: "🤔",
        keywords: "hmm ponder",
    },
    BuiltinEmoji {
        name: "cry",
        glyph: "😢",
        keywords: "sad tear",
    },
    BuiltinEmoji {
        name: "sob",
        glyph: "😭",
        keywords: "sad cry tears",
    },
    BuiltinEmoji {
        name: "angry",
        glyph: "😠",
        keywords: "mad cross",
    },
    BuiltinEmoji {
        name: "shrug",
        glyph: "🤷",
        keywords: "idk whatever",
    },
    BuiltinEmoji {
        name: "thumbs_up",
        glyph: "👍",
        keywords: "ok like yes",
    },
    BuiltinEmoji {
        name: "thumbs_down",
        glyph: "👎",
        keywords: "no dislike",
    },
    BuiltinEmoji {
        name: "clap",
        glyph: "👏",
        keywords: "applause bravo",
    },
    BuiltinEmoji {
        name: "wave",
        glyph: "👋",
        keywords: "hello hi bye",
    },
    BuiltinEmoji {
        name: "pray",
        glyph: "🙏",
        keywords: "thanks please",
    },
    BuiltinEmoji {
        name: "muscle",
        glyph: "💪",
        keywords: "strong flex",
    },
    BuiltinEmoji {
        name: "eyes",
        glyph: "👀",
        keywords: "look watch",
    },
    BuiltinEmoji {
        name: "fire",
        glyph: "🔥",
        keywords: "hot lit",
    },
    BuiltinEmoji {
        name: "sparkles",
        glyph: "✨",
        keywords: "shiny stars",
    },
    BuiltinEmoji {
        name: "star",
        glyph: "⭐",
        keywords: "favorite",
    },
    BuiltinEmoji {
        name: "tada",
        glyph: "🎉",
        keywords: "party celebrate",
    },
    BuiltinEmoji {
        name: "rocket",
        glyph: "🚀",
        keywords: "launch ship",
    },
    BuiltinEmoji {
        name: "heart",
        glyph: "❤️",
        keywords: "love red",
    },
    BuiltinEmoji {
        name: "broken_heart",
        glyph: "💔",
        keywords: "sad love",
    },
    BuiltinEmoji {
        name: "check",
        glyph: "✅",
        keywords: "done yes ok",
    },
    BuiltinEmoji {
        name: "x",
        glyph: "❌",
        keywords: "no cross wrong",
    },
    BuiltinEmoji {
        name: "warning",
        glyph: "⚠️",
        keywords: "careful alert",
    },
    BuiltinEmoji {
        name: "question",
        glyph: "❓",
        keywords: "help ask",
    },
    BuiltinEmoji {
        name: "exclamation",
        glyph: "❗",
        keywords: "important alert",
    },
    BuiltinEmoji {
        name: "bulb",
        glyph: "💡",
        keywords: "idea light",
    },
    BuiltinEmoji {
        name: "coffee",
        glyph: "☕",
        keywords: "cup drink",
    },
    BuiltinEmoji {
        name: "pizza",
        glyph: "🍕",
        keywords: "food slice",
    },
    BuiltinEmoji {
        name: "cake",
        glyph: "🎂",
        keywords: "birthday dessert",
    },
    BuiltinEmoji {
        name: "musical_note",
        glyph: "🎵",
        keywords: "music song",
    },
    BuiltinEmoji {
        name: "headphones",
        glyph: "🎧",
        keywords: "music listen",
    },
    BuiltinEmoji {
        name: "cat",
        glyph: "🐱",
        keywords: "pet kitten",
    },
    BuiltinEmoji {
        name: "dog",
        glyph: "🐶",
        keywords: "pet puppy",
    },
    BuiltinEmoji {
        name: "sun",
        glyph: "☀️",
        keywords: "sunny bright",
    },
    BuiltinEmoji {
        name: "moon",
        glyph: "🌙",
        keywords: "night sleep",
    },
    BuiltinEmoji {
        name: "cloud",
        glyph: "☁️",
        keywords: "weather sky",
    },
    BuiltinEmoji {
        name: "rainbow",
        glyph: "🌈",
        keywords: "colors pride",
    },
];

fn valid_name_bytes(name: &str) -> bool {
    let bytes = name.as_bytes();
    (2..=32).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes[1..]
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
}

pub(super) fn valid_emote_name(name: &str) -> bool {
    valid_name_bytes(name)
}

pub(super) fn normalize_search(query: &str) -> String {
    query.trim().trim_matches(':').trim().to_ascii_lowercase()
}

pub(super) fn filter_builtin_emoji(query: &str) -> Vec<&'static BuiltinEmoji> {
    let query = normalize_search(query);
    BUILTIN_EMOJI
        .iter()
        .filter(|emoji| {
            query.is_empty()
                || emoji.name.contains(&query)
                || emoji
                    .keywords
                    .split_whitespace()
                    .any(|word| word.contains(&query))
        })
        .collect()
}

pub(super) fn filter_custom_emotes<'a>(emotes: &'a [Emote], query: &str) -> Vec<&'a Emote> {
    let query = normalize_search(query);
    emotes
        .iter()
        .filter(|emote| query.is_empty() || emote.name.contains(&query))
        .collect()
}

/// Only fetch/serve emote images from the server's hash-versioned emote
/// asset path; arbitrary asset URLs from a malformed payload are ignored.
pub(super) fn valid_emote_asset_url(url: &str) -> bool {
    let Some((path, query)) = url.split_once('?') else {
        return false;
    };
    if url.contains('#') {
        return false;
    }
    let Some(id) = path.strip_prefix("/v1/emotes/") else {
        return false;
    };
    if id.is_empty() || id.contains('/') || id == "." || id == ".." {
        return false;
    }
    let Some(hash) = query.strip_prefix("v=") else {
        return false;
    };
    !hash.is_empty() && hash.len() <= 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn emote_boundary_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == ':'
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum EmotePiece<'a> {
    Text(&'a str),
    BuiltinEmoji {
        name: &'static str,
        glyph: &'static str,
    },
    Emote {
        name: &'a str,
        url: &'a str,
    },
}

fn builtin_emoji(name: &str) -> Option<&'static BuiltinEmoji> {
    BUILTIN_EMOJI.iter().find(|emoji| emoji.name == name)
}

pub(super) fn split_emote_pieces<'a>(
    text: &'a str,
    emotes: &'a [Emote],
    images: &'a HashMap<String, Arc<Image>>,
) -> Vec<EmotePiece<'a>> {
    let mut pieces = Vec::new();
    let mut text_start = 0;
    let mut index = 0;
    while let Some(relative) = text[index..].find(':') {
        let start = index + relative;
        let Some(close) = text[start + 1..].find(':') else {
            break;
        };
        let end = start + 1 + close;
        let token_end = end + 1;
        let name = &text[start + 1..end];
        let before_ok = text[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !emote_boundary_char(c));
        let after_ok = text[token_end..]
            .chars()
            .next()
            .is_none_or(|c| !emote_boundary_char(c));
        if before_ok && after_ok {
            let matched = match emotes
                .iter()
                .find(|emote| valid_name_bytes(name) && emote.name == name)
            {
                Some(emote) => (valid_emote_asset_url(&emote.url)
                    && images.contains_key(&emote.url))
                .then_some(EmotePiece::Emote {
                    name: &emote.name,
                    url: &emote.url,
                }),
                None => builtin_emoji(name).map(|emoji| EmotePiece::BuiltinEmoji {
                    name: emoji.name,
                    glyph: emoji.glyph,
                }),
            };
            if let Some(piece) = matched {
                if text_start < start {
                    pieces.push(EmotePiece::Text(&text[text_start..start]));
                }
                pieces.push(piece);
                text_start = token_end;
                index = token_end;
                continue;
            }
        }
        index = start + 1;
    }
    if pieces.is_empty() {
        return vec![EmotePiece::Text(text)];
    }
    if text_start < text.len() {
        pieces.push(EmotePiece::Text(&text[text_start..]));
    }
    pieces
}

pub(super) fn validate_emote_bytes(bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() {
        return Err("The emote image is empty.".to_owned());
    }
    if bytes.len() > MAX_EMOTE_BYTES {
        return Err("That emote image is too large (256 KiB limit).".to_owned());
    }
    let png = bytes.starts_with(b"\x89PNG\r\n\x1a\n");
    let jpeg = bytes.starts_with(&[0xff, 0xd8, 0xff]);
    let webp = bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP";
    if !(png || jpeg || webp) {
        return Err("That file is not a supported image (PNG, JPEG, or WebP).".to_owned());
    }
    Ok(())
}

pub(super) fn read_emote_file(path: &std::path::Path) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let unreadable = || "Could not read the selected file.".to_owned();
    let metadata = std::fs::metadata(path).map_err(|_| unreadable())?;
    if !metadata.is_file() {
        return Err("Choose an emote image file.".to_owned());
    }
    if metadata.len() > MAX_EMOTE_BYTES as u64 {
        return Err("That emote image is too large (256 KiB limit).".to_owned());
    }
    let file = std::fs::File::open(path).map_err(|_| unreadable())?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_EMOTE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unreadable())?;
    validate_emote_bytes(&bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_emote() -> Emote {
        Emote {
            id: "e1".into(),
            name: "party".into(),
            url: "/v1/emotes/e1?v=abcdef".into(),
        }
    }

    fn sample_images(url: &str) -> HashMap<String, Arc<Image>> {
        let png = {
            let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
                4,
                4,
                image::Rgba([1, 2, 3, 255]),
            ));
            let mut bytes = Vec::new();
            image
                .write_to(
                    &mut std::io::Cursor::new(&mut bytes),
                    image::ImageFormat::Png,
                )
                .unwrap();
            bytes
        };
        HashMap::from([(
            url.to_owned(),
            Arc::new(Image::from_bytes(ImageFormat::Png, png)),
        )])
    }

    #[test]
    fn emote_names_validate_server_rules() {
        for ok in ["ab", "party", "a_b", "a1", &"a".repeat(32)] {
            assert!(valid_emote_name(ok), "{ok}");
        }
        for bad in ["", "a", "A", "1a", "a-b", "a b", &"a".repeat(33)] {
            assert!(!valid_emote_name(bad), "{bad}");
        }
    }

    #[test]
    fn emote_asset_urls_require_hash_versioned_server_path() {
        assert!(valid_emote_asset_url("/v1/emotes/e1?v=abcdef"));
        assert!(valid_emote_asset_url("/v1/emotes/e1?v=0123456789ABCDEF"));
        for bad in [
            "/v1/emotes/e1",
            "/v1/emotes/e1?v=",
            "/v1/emotes/e1?v=xyz",
            "/v1/emotes/e1?v=abcdef&x=1",
            "/v1/emotes/e1?v=abcdef#frag",
            "/v1/emotes/../e1?v=abcdef",
            "/v1/server-icon/e1?v=abcdef",
            "https://evil.example/v1/emotes/e1?v=abcdef",
        ] {
            assert!(!valid_emote_asset_url(bad), "{bad}");
        }
    }

    #[test]
    fn emote_tokens_require_boundaries_and_loaded_images() {
        fn parse<'a>(
            text: &'a str,
            emotes: &'a [Emote],
            images: &'a HashMap<String, Arc<Image>>,
        ) -> Vec<EmotePiece<'a>> {
            split_emote_pieces(text, emotes, images)
        }
        let emote = sample_emote();
        let images = sample_images(&emote.url);
        let emotes = vec![emote.clone()];
        assert_eq!(
            parse("hi :party:!", &emotes, &images),
            vec![
                EmotePiece::Text("hi "),
                EmotePiece::Emote {
                    name: "party",
                    url: "/v1/emotes/e1?v=abcdef",
                },
                EmotePiece::Text("!"),
            ]
        );
        assert_eq!(
            parse(":party:", &emotes, &images),
            vec![EmotePiece::Emote {
                name: "party",
                url: &emote.url
            }]
        );
        assert_eq!(
            parse("hi :eyes:!", &emotes, &images),
            vec![
                EmotePiece::Text("hi "),
                EmotePiece::BuiltinEmoji {
                    name: "eyes",
                    glyph: "👀",
                },
                EmotePiece::Text("!"),
            ]
        );
        assert_eq!(
            parse(":eyes:", &emotes, &images),
            vec![EmotePiece::BuiltinEmoji {
                name: "eyes",
                glyph: "👀",
            }]
        );
        assert_eq!(
            parse(":x:", &emotes, &images),
            vec![EmotePiece::BuiltinEmoji {
                name: "x",
                glyph: "❌",
            }]
        );
        for literal in [
            "foo:party:bar",
            "foo:party:",
            ":party:bar",
            "::party::",
            "party:",
            ":party",
            ":unknown:",
            ":Party:",
            ":p:",
        ] {
            assert_eq!(
                parse(literal, &emotes, &images),
                vec![EmotePiece::Text(literal)],
                "{literal}"
            );
        }
        let no_images = HashMap::new();
        let missing = split_emote_pieces(":party:", &emotes, &no_images);
        assert_eq!(missing, vec![EmotePiece::Text(":party:")]);
        let invalid_url = vec![Emote {
            url: "/v1/server-icon/e1?v=abcdef".into(),
            ..emote.clone()
        }];
        assert_eq!(
            split_emote_pieces(":party:", &invalid_url, &images),
            vec![EmotePiece::Text(":party:")]
        );
    }

    #[test]
    fn builtin_and_custom_search_filter_names_and_keywords() {
        let builtins = filter_builtin_emoji("happy");
        assert!(builtins.iter().any(|emoji| emoji.name == "smile"));
        assert!(
            filter_builtin_emoji(":rocket:")
                .iter()
                .any(|emoji| emoji.name == "rocket")
        );
        assert_eq!(filter_builtin_emoji("definitely-no-match").len(), 0);
        let emotes = vec![
            sample_emote(),
            Emote {
                id: "e2".into(),
                name: "wave_hi".into(),
                url: "/v1/emotes/e2?v=aaaa".into(),
            },
        ];
        let custom = filter_custom_emotes(&emotes, "PARTY");
        assert_eq!(custom.len(), 1);
        assert_eq!(custom[0].name, "party");
        assert_eq!(filter_custom_emotes(&emotes, "hi").len(), 1);
    }

    #[test]
    fn emote_file_validation_checks_size_and_magic() {
        assert!(validate_emote_bytes(b"\x89PNG\r\n\x1a\nrest").is_ok());
        assert!(validate_emote_bytes(&[0xff, 0xd8, 0xff, 0]).is_ok());
        assert!(validate_emote_bytes(b"RIFF1234WEBPrest").is_ok());
        assert!(validate_emote_bytes(b"").unwrap_err().contains("empty"));
        assert!(
            validate_emote_bytes(b"not an image")
                .unwrap_err()
                .contains("PNG, JPEG, or WebP")
        );
        let too_large = vec![0u8; MAX_EMOTE_BYTES + 1];
        assert!(
            validate_emote_bytes(&too_large)
                .unwrap_err()
                .contains("256 KiB")
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("party.png");
        std::fs::write(&path, b"\x89PNG\r\n\x1a\nrest").unwrap();
        assert!(read_emote_file(&path).is_ok());
        std::fs::write(&path, b"nope").unwrap();
        assert!(read_emote_file(&path).is_err());
        assert!(read_emote_file(dir.path()).is_err());
    }
}

fn picker_option(
    palette: Palette,
    id: String,
    debug: String,
    label: String,
    content: gpui::AnyElement,
) -> gpui::Stateful<Div> {
    let debug_id = debug;
    div()
        .id(id)
        .debug_selector(move || debug_id.clone())
        .aria_label(label)
        .role(gpui::Role::Button)
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .w_full()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .rounded(px(6.0))
        .px_2()
        .py_1()
        .text_sm()
        .text_color(col(palette.secondary_text()))
        .hover(|style| style.bg(col(palette.hover())).text_color(col(palette.text)))
        .focus_ring(palette)
        .child(content)
}

pub(super) fn emote_picker_element(
    palette: Palette,
    index: usize,
    query: Entity<TextInput>,
    query_value: String,
    emotes: &[Emote],
    thumbnails: &HashMap<String, Arc<Image>>,
    cx: &mut Context<ShellState>,
) -> gpui::AnyElement {
    let builtins = filter_builtin_emoji(&query_value);
    let custom = filter_custom_emotes(emotes, &query_value);
    let mut panel = div()
        .id("emote-picker")
        .debug_selector(|| "emote-picker".into())
        .flex()
        .flex_col()
        .gap_1()
        .max_h(px(260.0))
        .overflow_y_scroll()
        .rounded(px(8.0))
        .border_1()
        .border_color(col(palette.hairline()))
        .bg(col(palette.surface))
        .p_2()
        .text_sm()
        .text_color(col(palette.text))
        .occlude()
        .child(
            div()
                .rounded(px(6.0))
                .border_1()
                .border_color(col(palette.outline()))
                .bg(col(palette.input_bg()))
                .px_2()
                .py_1()
                .child(query),
        );
    if builtins.is_empty() && custom.is_empty() {
        panel = panel.child(
            div()
                .px_2()
                .py_2()
                .text_xs()
                .text_color(col(palette.muted()))
                .child("No emotes match."),
        );
        return panel.into_any_element();
    }
    if !builtins.is_empty() {
        panel = panel.child(
            div()
                .px_1()
                .pt_1()
                .text_xs()
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(col(palette.muted()))
                .child("Emoji"),
        );
        for emoji in builtins {
            let glyph = emoji.glyph;
            let name = emoji.name;
            let content = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(24.0)).text_lg().child(glyph))
                .child(div().text_xs().child(format!(":{name}:")))
                .into_any_element();
            let option = picker_option(
                palette,
                format!("emote-option-builtin-{name}"),
                format!("emote-option-builtin-{name}"),
                format!("{glyph} :{name}:"),
                content,
            )
            .on_click(cx.listener(move |this, _event, _window, cx| {
                this.choose_builtin_emoji(glyph, cx);
            }))
            .on_key_down(cx.listener(
                move |this, event: &KeyDownEvent, _window, cx| {
                    let key = event.keystroke.key.as_str();
                    if (key == "enter" || key == "space") && index < this.servers.len() {
                        this.choose_builtin_emoji(glyph, cx);
                    }
                },
            ));
            panel = panel.child(option);
        }
    }
    if !custom.is_empty() {
        panel = panel.child(
            div()
                .px_1()
                .pt_1()
                .text_xs()
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(col(palette.muted()))
                .child("Server emotes"),
        );
        for emote in custom {
            let name = emote.name.clone();
            let preview = if let Some(image) = thumbnails.get(&emote.url) {
                img(image.clone())
                    .size(px(20.0))
                    .object_fit(ObjectFit::Contain)
                    .into_any_element()
            } else {
                div()
                    .size(px(20.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .into_any_element()
            };
            let content = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(preview)
                .child(div().text_xs().child(format!(":{}:", emote.name)))
                .into_any_element();
            let option = picker_option(
                palette,
                format!("emote-option-custom-{}", emote.name),
                format!("emote-option-custom-{}", emote.name),
                format!(":{}:", emote.name),
                content,
            )
            .on_click({
                let name = name.clone();
                cx.listener(move |this, _event, _window, cx| {
                    this.choose_custom_emote(name.clone(), cx);
                })
            })
            .on_key_down({
                let name = name.clone();
                cx.listener(move |this, event: &KeyDownEvent, _window, cx| {
                    let key = event.keystroke.key.as_str();
                    if (key == "enter" || key == "space") && index < this.servers.len() {
                        this.choose_custom_emote(name.clone(), cx);
                    }
                })
            });
            panel = panel.child(option);
        }
    }
    panel.into_any_element()
}
