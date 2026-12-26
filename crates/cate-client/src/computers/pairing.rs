//! Reading a scanned link or a typed code, before anything is dialled.
use cate_protocol::pairing::{DirectInvitation, pairing_link_code};

pub const NOT_A_PAIRING_CODE: &str = "That is not a Cate pairing code.";

/// The invitation `text` carries: a pairing link or the typed code.
pub fn pairing_invitation(text: &str) -> Result<DirectInvitation, &'static str> {
    let text = text.trim();
    let code = pairing_link_code(text).unwrap_or(text);
    DirectInvitation::from_code(code)
        .ok()
        .filter(DirectInvitation::valid)
        .ok_or(NOT_A_PAIRING_CODE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_and_its_typed_code_name_the_same_computer() {
        let mut key = [7; 44];
        key[..12].copy_from_slice(&[0x30, 0x2a, 0x30, 5, 6, 3, 0x2b, 0x65, 0x70, 3, 33, 0]);
        let invitation = DirectInvitation {
            workspace: [3; 32],
            runtime_key: key,
            endpoint: "127.0.0.1:4000".parse().unwrap(),
            direct: "127.0.0.1:4001".parse().unwrap(),
            secret: [9; 32],
        };
        let code = invitation.to_code().unwrap();
        let link = format!("{}{}", cate_protocol::pairing::PAIRING_WEB_LINK, *code);
        for text in [code.to_string(), link, format!("  {}  ", *code)] {
            assert_eq!(pairing_invitation(&text).ok().unwrap().workspace, [3; 32]);
        }
        assert_eq!(pairing_invitation("hello").err(), Some(NOT_A_PAIRING_CODE));
    }
}
