pub use db_common::utils::fts_query;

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
