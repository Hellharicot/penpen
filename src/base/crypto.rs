use base64::{Engine, engine::general_purpose::STANDARD};
use sha2::{Digest, Sha256};

pub fn sha256(input: &str) -> String {
    sha256_bytes(input.as_bytes())
}

pub fn sha256_bytes(input: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn base64_encode<T: AsRef<[u8]>>(input: T) -> String {
    STANDARD.encode(input)
}

#[cfg(test)]
mod tests {
    use super::{base64_encode, sha256};

    #[test]
    fn test_sha256() {
        assert_eq!(
            sha256("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn test_base64_encode() {
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }
}
