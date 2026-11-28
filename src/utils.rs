/// Builds an FTS5 `MATCH` expression from free-form user input.
///
/// Input is split into alphanumeric terms, so FTS5 operators typed by the user
/// are treated as plain text. Every term is matched as a token prefix, which
/// keeps search-as-you-type working ("yog lig" matches "Yogurt Light").
/// Returns `None` when the input contains nothing searchable.
pub fn fts_query(raw: &str) -> Option<String> {
    let terms: Vec<String> = raw
        .split(|c: char| !c.is_alphanumeric())
        .filter(|term| !term.is_empty())
        .take(8)
        .map(|term| format!("\"{term}\"*"))
        .collect();

    if terms.is_empty() {
        return None;
    }

    Some(terms.join(" AND "))
}

pub fn clean_food_barcode(raw: &str, normalize_to_gtin13: bool) -> Option<String> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();

    match bytes.len() {
        8 | 12 | 13 | 14 => {}
        _ => return None,
    }

    let (&check_digit_ascii, payload) = bytes.split_last()?;
    if !check_digit_ascii.is_ascii_digit() {
        return None;
    }
    let expected_check_digit = (check_digit_ascii - b'0') as u32;

    let mut sum: u32 = 0;
    let mut weight: u32 = 3;

    for &b in payload.iter().rev() {
        if !b.is_ascii_digit() {
            return None;
        }
        sum += (b - b'0') as u32 * weight;
        weight ^= 2;
    }

    let calculated_check_digit = (10 - (sum % 10)) % 10;
    if calculated_check_digit != expected_check_digit {
        return None;
    }

    if normalize_to_gtin13 && bytes.len() == 12 {
        let mut padded = String::with_capacity(13);
        padded.push('0');
        padded.push_str(trimmed);
        Some(padded)
    } else {
        Some(trimmed.to_owned())
    }
}
