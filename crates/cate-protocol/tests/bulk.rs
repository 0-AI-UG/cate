use cate_protocol::{BulkControl, BulkDescriptor, Message};
use serde_json::json;

#[test]
fn bulk_controls_have_typed_strict_wire_shapes_separate_from_rpc_requests() {
    let message = Message::Bulk {
        control: BulkControl::Ready {
            id: 9,
            window_bytes: 262144,
        },
    };
    let wire = json!({"type":"bulk","control":{"kind":"ready","id":9,"windowBytes":262144}});
    assert_eq!(serde_json::to_value(&message).unwrap(), wire);
    assert_eq!(serde_json::from_value::<Message>(wire).unwrap(), message);
    assert!(
        serde_json::from_value::<Message>(
            json!({"type":"bulk","control":{"kind":"ack","id":9,"through":1,"role":"admitted"}})
        )
        .is_err()
    );
    let offer = Message::Bulk {
        control: BulkControl::Offer {
            descriptor: BulkDescriptor {
                id: 9,
                length: 0,
                sha256: [0; 32],
            },
        },
    };
    assert_eq!(
        serde_json::from_slice::<Message>(&serde_json::to_vec(&offer).unwrap()).unwrap(),
        offer
    );
}

#[test]
fn resource_tickets_round_trip_without_debug_output_disclosing_the_secret() {
    let ticket = cate_protocol::BulkTicket::from_bytes([211; 16]);
    assert_eq!(format!("{ticket:?}"), "BulkTicket([redacted])");
    assert_eq!(
        serde_json::from_slice::<cate_protocol::BulkTicket>(&serde_json::to_vec(&ticket).unwrap())
            .unwrap(),
        ticket
    );
    assert!(serde_json::from_value::<cate_protocol::BulkTicket>(json!([1, 2, 3])).is_err());
}
