use unicode_normalization::UnicodeNormalization;

const MAX_NAME: usize = 64;

pub(crate) enum NameError {
    Length,
    Control,
}

pub(crate) fn normalize(input: &str) -> Result<String, NameError> {
    let name: String = input.trim().nfc().collect();
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Err(NameError::Length);
    }
    if name.chars().any(char::is_control) {
        return Err(NameError::Control);
    }
    Ok(name)
}
