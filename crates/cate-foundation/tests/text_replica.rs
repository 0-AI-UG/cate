use cate_foundation::{TextReplica, TextSeed};
use cate_model::{
    TextActorId, TextBufferId, TextEdit, TextError as E, TextInverse, TextLimits, TextReplace,
    TextReplaceTarget,
};
fn limits() -> TextLimits {
    TextLimits {
        max_visible_bytes: 4096,
        max_edit_bytes: 1024,
        max_operations: 4096,
        max_changes: 256,
        max_actors: 16,
        max_history_bytes: 1024 * 1024,
        max_checkpoint_bytes: 1024 * 1024,
    }
}
fn seed(text: &str) -> TextSeed {
    TextSeed::new(TextBufferId::new([1; 16]).unwrap(), text, limits()).unwrap()
}
fn actor(n: u8) -> TextActorId {
    TextActorId::new([n; 16]).unwrap()
}
fn edit(replica: &mut TextReplica, start: u32, delete_bytes: u32, insert: &str) -> Result<(), E> {
    replica
        .edit(&TextEdit {
            expected: replica.snapshot().unwrap().version,
            start,
            delete_bytes,
            insert: insert.into(),
        })
        .map(|_| ())
}
fn inverse(replica: &mut TextReplica, change: [u8; 32]) -> Result<(), E> {
    replica
        .invert(&TextInverse {
            expected: replica.snapshot().unwrap().version,
            change,
        })
        .map(|_| ())
}

#[test]
fn every_typed_step_can_be_undone_and_redone_in_order() {
    let mut a = seed("first\n").join(actor(1), limits()).unwrap();
    let mut texts = vec!["first\n".to_owned()];
    let mut steps = Vec::new();
    let mut step = |a: &mut TextReplica, start, removed, text| {
        edit(a, start, removed, text).unwrap();
        steps.push(a.last_local_change().unwrap());
        texts.push(a.snapshot().unwrap().text);
    };
    step(&mut a, 0, 6, "C");
    step(&mut a, 1, 0, "AT");
    step(&mut a, 3, 0, "E\n");
    // Undone, this comes back as other characters than the typed ones.
    step(&mut a, 1, 3, "");
    let mut undone = Vec::new();
    for (step, text) in steps.iter().zip(&texts).rev() {
        inverse(&mut a, *step).unwrap();
        undone.push(a.last_local_change().unwrap());
        assert_eq!(&a.snapshot().unwrap().text, text);
    }
    for (step, text) in undone.iter().rev().zip(&texts[1..]) {
        assert_eq!(inverse(&mut a, *step), Ok(()), "redo to {text:?}");
        assert_eq!(&a.snapshot().unwrap().text, text);
    }
}

#[test]
fn participant_inverse_and_redo_preserve_peer_text_inside_the_edit() {
    let mut a = seed("ab").join(actor(1), limits()).unwrap();
    edit(&mut a, 1, 0, "界🙂").unwrap();
    let insertion = a.last_local_change().unwrap();
    let mut b = a.branch(actor(2));
    edit(&mut b, 4, 0, "peer").unwrap();
    assert_eq!(inverse(&mut b, insertion), Err(E::UndoConflict));
    a.merge(&b).unwrap();
    inverse(&mut a, insertion).unwrap();
    let undone = a.last_local_change().unwrap();
    assert_eq!(a.snapshot().unwrap().text, "apeerb");
    assert_eq!(inverse(&mut a, insertion), Err(E::UndoConflict));
    inverse(&mut a, undone).unwrap();
    assert_eq!(a.snapshot().unwrap().text, "a界peer🙂b");
}

#[test]
fn participant_inverse_restores_batch_replacements_and_refuses_competing_deletion() {
    let mut a = seed("a 猫 center 猫 b").join(actor(1), limits()).unwrap();
    let before = a.snapshot().unwrap();
    a.replace(&TextReplace {
        expected: before.version,
        query: "猫".into(),
        replacement: "🐾".into(),
        target: TextReplaceTarget::All,
        whole_word: false,
        ignore_case: false,
        regex: false,
    })
    .unwrap();
    let batch = a.last_local_change().unwrap();
    inverse(&mut a, batch).unwrap();
    assert_eq!(a.snapshot().unwrap().text, before.text);

    let source = seed("a猫b");
    let mut a = source.join(actor(1), limits()).unwrap();
    let mut b = source.join(actor(2), limits()).unwrap();
    edit(&mut a, 1, 3, "🐾").unwrap();
    let first = a.last_local_change().unwrap();
    edit(&mut b, 1, 3, "").unwrap();
    a.merge(&b).unwrap();
    assert_eq!(inverse(&mut a, first), Err(E::UndoConflict));
    assert_eq!(a.snapshot().unwrap().text, "a🐾b");
}

#[test]
fn utf8_splices_preserve_text_boundaries_and_stale_or_noop_edits_do_not_spend_history() {
    let mut replica = seed("A界e\u{301}\r\n").join(actor(1), limits()).unwrap();
    let old = replica.snapshot().unwrap();
    assert_eq!(edit(&mut replica, 2, 1, "x"), Err(E::InvalidEdit));
    edit(&mut replica, 1, 3, "🙂").unwrap();
    assert_eq!(replica.snapshot().unwrap().text, "A🙂e\u{301}\r\n");
    let current = replica.snapshot().unwrap();
    assert_eq!(
        replica.edit(&TextEdit {
            expected: old.version,
            start: 0,
            delete_bytes: 0,
            insert: "stale".into()
        }),
        Err(E::Stale)
    );
    edit(&mut replica, 0, 1, "A").unwrap();
    let after = replica.snapshot().unwrap();
    assert_eq!(after.version, current.version);
    assert_eq!(after.history, current.history);
}
#[test]
fn literal_replace_is_one_change_and_keeps_concurrently_edited_unmatched_text() {
    let seed = seed("猫 between 猫");
    let mut a = seed.join(actor(1), limits()).unwrap();
    let mut b = seed.join(actor(2), limits()).unwrap();
    let before = a.snapshot().unwrap();
    let mut replace = TextReplace {
        expected: before.version.clone(),
        query: "猫".into(),
        replacement: "x".repeat(513),
        target: TextReplaceTarget::All,
        whole_word: false,
        ignore_case: false,
        regex: false,
    };
    assert_eq!(a.replace(&replace), Err(E::Limit));
    assert_eq!(a.snapshot().unwrap().version, before.version);
    assert_eq!(a.snapshot().unwrap().history, before.history);
    assert_eq!(a.snapshot().unwrap().text, before.text);

    replace.replacement = "🐾".into();
    replace.target = TextReplaceTarget::One { start: 1 };
    assert_eq!(a.replace(&replace), Err(E::InvalidEdit));
    replace.target = TextReplaceTarget::All;
    a.replace(&replace).unwrap();
    let batch = a.snapshot().unwrap();
    assert_eq!(batch.history.changes, before.history.changes + 1);
    assert_eq!(batch.text, "🐾 between 🐾");

    edit(&mut b, 4, 7, "inside").unwrap();
    a.merge(&b).unwrap();
    b.merge(&a).unwrap();
    assert_eq!(a.snapshot().unwrap().text, "🐾 inside 🐾");
    assert_eq!(a.snapshot().unwrap().version, b.snapshot().unwrap().version);
}

#[test]
fn disconnected_participants_converge_and_duplicate_or_ancestor_delivery_is_free() {
    let seed = seed("ab界\n");
    let mut a = seed.join(actor(1), limits()).unwrap();
    let mut b = seed.join(actor(2), limits()).unwrap();
    assert_eq!(a.snapshot().unwrap().version, b.snapshot().unwrap().version);
    edit(&mut a, 0, 0, "α").unwrap();
    let end = b.snapshot().unwrap().text.len() as u32;
    edit(&mut b, end, 0, "🙂").unwrap();
    a.merge(&b).unwrap();
    b.merge(&a).unwrap();
    assert_eq!(a.snapshot().unwrap().text, "αab界\n🙂");
    assert_eq!(a.snapshot().unwrap().version, b.snapshot().unwrap().version);
    let before = a.snapshot().unwrap();
    a.merge(&b).unwrap();
    a.merge(&seed.join(actor(3), limits()).unwrap()).unwrap();
    assert_eq!(a.snapshot().unwrap().history, before.history);
    assert_eq!(a.snapshot().unwrap().version, before.version);
}
#[test]
fn concurrent_deletion_preserves_another_participants_inserted_text() {
    let seed = seed("abcd");
    let mut a = seed.join(actor(1), limits()).unwrap();
    let mut b = seed.join(actor(2), limits()).unwrap();
    edit(&mut a, 1, 2, "").unwrap();
    edit(&mut b, 2, 0, "X").unwrap();
    a.merge(&b).unwrap();
    b.merge(&a).unwrap();
    assert_eq!(a.snapshot().unwrap().text, "aXd");
    assert_eq!(b.snapshot().unwrap().text, "aXd");
}
#[test]
fn actor_collisions_cross_buffer_and_recreated_seed_history_fail_without_mutation() {
    let seed = seed("base");
    let mut a = seed.join(actor(1), limits()).unwrap();
    let mut b = seed.join(actor(1), limits()).unwrap();
    edit(&mut a, 0, 0, "one").unwrap();
    edit(&mut b, 0, 0, "two").unwrap();
    let before = a.snapshot().unwrap();
    assert_eq!(a.merge(&b), Err(E::ActorCollision));
    assert_eq!(a.snapshot().unwrap().version, before.version);
    let other = TextSeed::new(TextBufferId::new([2; 16]).unwrap(), "base", limits())
        .unwrap()
        .join(actor(3), limits())
        .unwrap();
    assert_eq!(a.merge(&other), Err(E::DifferentBuffer));
    let recreated = TextSeed::new(TextBufferId::new([1; 16]).unwrap(), "different", limits())
        .unwrap()
        .join(actor(4), limits())
        .unwrap();
    assert_eq!(a.merge(&recreated), Err(E::ActorCollision));
    assert_eq!(a.snapshot().unwrap().text, before.text);
    assert_eq!(a.snapshot().unwrap().history, before.history);
}
#[test]
fn generated_checkpoint_recovery_preserves_actor_sequence_and_full_causal_history() {
    let seed = seed("base");
    let mut a = seed.join(actor(1), limits()).unwrap();
    edit(&mut a, 4, 0, "X").unwrap();
    let checkpoint = a.checkpoint().unwrap();
    assert_eq!(checkpoint.actor(), actor(1));
    let mut recovered = TextReplica::recover(&checkpoint, limits()).unwrap();
    assert_eq!(recovered.actor(), actor(1));
    assert_eq!(recovered.last_local_change(), a.last_local_change());
    assert_eq!(
        recovered.snapshot().unwrap().version,
        a.snapshot().unwrap().version
    );
    edit(&mut recovered, 5, 0, "Y").unwrap();
    let mut b = seed.join(actor(2), limits()).unwrap();
    b.merge(&recovered).unwrap();
    a.merge(&recovered).unwrap();
    assert_eq!(b.snapshot().unwrap().text, "baseXY");
    assert_eq!(a.snapshot().unwrap().text, "baseXY");
    assert_eq!(recovered.snapshot().unwrap().history.changes, 3);
}
#[test]
fn visible_edit_history_actor_and_checkpoint_limits_preserve_the_owned_state() {
    let base = seed("abcd");
    let usage = base
        .join(actor(1), limits())
        .unwrap()
        .snapshot()
        .unwrap()
        .history;
    for mut constrained in [
        TextLimits {
            max_visible_bytes: 4,
            max_edit_bytes: 4,
            ..limits()
        },
        TextLimits {
            max_operations: usage.operations as u32,
            ..limits()
        },
        TextLimits {
            max_changes: 1,
            ..limits()
        },
        TextLimits {
            max_history_bytes: usage.raw_bytes as u32,
            ..limits()
        },
    ] {
        constrained.max_edit_bytes = constrained
            .max_edit_bytes
            .min(constrained.max_visible_bytes);
        let mut a = base.join(actor(1), constrained).unwrap();
        let before = a.snapshot().unwrap();
        assert_eq!(edit(&mut a, 0, 0, "X"), Err(E::Limit));
        assert_eq!(a.snapshot().unwrap().version, before.version);
        assert_eq!(a.snapshot().unwrap().text, before.text);
        assert_eq!(a.snapshot().unwrap().history, before.history);
    }
    let mut a = base
        .join(
            actor(1),
            TextLimits {
                max_edit_bytes: 1,
                ..limits()
            },
        )
        .unwrap();
    assert_eq!(edit(&mut a, 0, 0, "界"), Err(E::Limit));
    let tight = TextLimits {
        max_actors: 2,
        ..limits()
    };
    let mut a = base.join(actor(1), tight).unwrap();
    let mut b = base.join(actor(2), tight).unwrap();
    edit(&mut a, 0, 0, "A").unwrap();
    edit(&mut b, 0, 0, "B").unwrap();
    let before = a.snapshot().unwrap();
    assert_eq!(a.merge(&b), Err(E::Limit));
    assert_eq!(a.snapshot().unwrap().version, before.version);
    let size = base
        .join(actor(1), limits())
        .unwrap()
        .checkpoint()
        .unwrap()
        .bytes()
        .len() as u32;
    let mut a = base
        .join(
            actor(1),
            TextLimits {
                max_checkpoint_bytes: size,
                ..limits()
            },
        )
        .unwrap();
    edit(&mut a, 0, 0, &"x".repeat(256)).unwrap();
    let before = a.snapshot().unwrap();
    assert!(matches!(a.checkpoint(), Err(E::Limit)));
    assert_eq!(a.snapshot().unwrap().text, before.text);
}

#[test]
fn explicit_participant_branches_keep_current_history_without_recreating_a_seed() {
    let mut owner = seed("base").join(actor(1), limits()).unwrap();
    edit(&mut owner, 4, 0, " joined").unwrap();
    let before = owner.snapshot().unwrap();
    let mut participant = owner.branch(actor(2));
    assert_eq!(participant.actor(), actor(2));
    assert_eq!(participant.snapshot().unwrap().version, before.version);
    assert_eq!(participant.snapshot().unwrap().history, before.history);
    edit(&mut owner, 0, 0, "owner ").unwrap();
    edit(&mut participant, 11, 0, " participant").unwrap();
    owner.merge(&participant).unwrap();
    participant.merge(&owner).unwrap();
    assert_eq!(
        owner.snapshot().unwrap().text,
        "owner base joined participant"
    );
    assert_eq!(
        participant.snapshot().unwrap().version,
        owner.snapshot().unwrap().version
    );
}

#[test]
fn sealed_private_recovery_keeps_exact_actor_history_and_rejects_untrusted_envelopes() {
    use cate_foundation::SigningKey;
    let (key, _) = SigningKey::generate().unwrap();
    let (other, _) = SigningKey::generate().unwrap();
    let context = [9; 32];
    let mut a = seed("base").join(actor(1), limits()).unwrap();
    edit(&mut a, 4, 0, " local").unwrap();
    let bytes = a.checkpoint().unwrap().seal(&key, context).unwrap();
    let mut recovered =
        TextReplica::recover_sealed(&bytes, key.public_key(), context, limits()).unwrap();
    assert_eq!(recovered.actor(), a.actor());
    assert_eq!(recovered.last_local_change(), a.last_local_change());
    assert_eq!(
        recovered.snapshot().unwrap().version,
        a.snapshot().unwrap().version
    );
    edit(&mut recovered, 10, 0, " recovered").unwrap();
    a.merge(&recovered).unwrap();
    assert_eq!(a.snapshot().unwrap().text, "base local recovered");
    for cut in [0, 1, 64, bytes.len() - 1] {
        assert!(
            TextReplica::recover_sealed(&bytes[..cut], key.public_key(), context, limits())
                .is_err()
        );
    }
    for index in [0, bytes.len() / 2, bytes.len() - 1] {
        let mut changed = bytes.clone();
        changed[index] ^= 1;
        assert!(matches!(
            TextReplica::recover_sealed(&changed, key.public_key(), context, limits()),
            Err(E::InvalidReplica)
        ));
    }
    assert!(TextReplica::recover_sealed(&bytes, other.public_key(), context, limits()).is_err());
    assert!(TextReplica::recover_sealed(&bytes, key.public_key(), [8; 32], limits()).is_err());
}

#[test]
fn authenticated_checkpoint_admission_checks_history_and_byte_limits_before_loading() {
    use cate_foundation::SigningKey;
    let (key, _) = SigningKey::generate().unwrap();
    let mut a = seed("界🙂").join(actor(1), limits()).unwrap();
    edit(&mut a, 7, 0, "more").unwrap();
    let bytes = a.checkpoint().unwrap().seal(&key, [5; 32]).unwrap();
    for constrained in [
        TextLimits {
            max_operations: 1,
            ..limits()
        },
        TextLimits {
            max_changes: 1,
            ..limits()
        },
        TextLimits {
            max_checkpoint_bytes: 1,
            ..limits()
        },
        TextLimits {
            max_history_bytes: 1,
            ..limits()
        },
    ] {
        assert!(matches!(
            TextReplica::recover_sealed(&bytes, key.public_key(), [5; 32], constrained),
            Err(E::Limit)
        ));
    }
    let empty = [0; 32];
    assert!(TextReplica::recover_sealed(&empty, key.public_key(), [5; 32], limits()).is_err());
}

#[test]
fn regex_replace_expands_captures_per_match_and_rejects_invalid_patterns() {
    let mut a = seed("x = 1; yy = 22; ;").join(actor(1), limits()).unwrap();
    let before = a.snapshot().unwrap();
    let mut replace = TextReplace {
        expected: before.version.clone(),
        query: r"(\w+) = (\d+)".into(),
        replacement: "${2} == $1 $$".into(),
        target: TextReplaceTarget::One { start: 7 },
        whole_word: false,
        ignore_case: false,
        regex: true,
    };
    a.replace(&replace).unwrap();
    assert_eq!(a.snapshot().unwrap().text, "x = 1; 22 == yy $; ;");
    replace.expected = a.snapshot().unwrap().version;
    replace.target = TextReplaceTarget::All;
    a.replace(&replace).unwrap();
    let after = a.snapshot().unwrap();
    assert_eq!(after.text, "1 == x $; 22 == yy $; ;");
    assert_eq!(after.history.changes, before.history.changes + 2);

    // Literal mode keeps `$1` as text; empty regex matches are skipped.
    replace.expected = after.version.clone();
    replace.query = "x".into();
    replace.replacement = "$1".into();
    replace.regex = false;
    a.replace(&replace).unwrap();
    assert_eq!(a.snapshot().unwrap().text, "1 == $1 $; 22 == yy $; ;");
    replace.expected = a.snapshot().unwrap().version;
    replace.query = "q*".into();
    replace.regex = true;
    let unchanged = a.snapshot().unwrap();
    assert_eq!(a.replace(&replace), Ok(unchanged.version.clone()));
    replace.query = "(".into();
    assert_eq!(a.replace(&replace), Err(E::InvalidEdit));
    assert_eq!(a.snapshot().unwrap().text, unchanged.text);
}
