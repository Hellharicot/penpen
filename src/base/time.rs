pub fn now() -> String {
    jiff::Timestamp::now().to_string()
}

pub fn current_date() -> String {
    jiff::Zoned::now().date().to_string()
}

/// The local time, fit for a file name.
pub fn timestamp() -> String {
    jiff::Zoned::now().strftime("%Y-%m-%dT%H-%M-%S").to_string()
}
