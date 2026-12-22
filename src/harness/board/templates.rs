//! What a new document of the blackboard starts from, embedded in the binary.

pub fn blackboard_template(name: &str) -> Option<&'static str> {
    match name {
        "architecture" => Some(include_str!(
            "../../../assets/harness/blackboard/architecture.md"
        )),
        "audit" => Some(include_str!("../../../assets/harness/blackboard/audit.md")),
        "exploration" => Some(include_str!(
            "../../../assets/harness/blackboard/exploration.md"
        )),
        "review" => Some(include_str!("../../../assets/harness/blackboard/review.md")),
        _ => None,
    }
}
