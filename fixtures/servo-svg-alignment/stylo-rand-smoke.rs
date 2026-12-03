fn before(seed: u64) -> f32 {
    use rand_before::{Rng, SeedableRng, rngs::SmallRng};
    SmallRng::seed_from_u64(seed).r#gen()
}

fn after(seed: u64) -> f32 {
    use rand_after::{RngExt, SeedableRng, rngs::SmallRng};
    SmallRng::seed_from_u64(seed).random()
}

#[test]
fn each_sampler_is_deterministic_and_stays_inside_the_css_range() {
    for sample in [before, after] {
        let mut samples = std::collections::BTreeSet::new();
        for seed in (0..4096).chain([u64::MAX / 2, u64::MAX]) {
            let value = sample(seed);
            assert!((0.0..1.0).contains(&value));
            assert_eq!(sample(seed).to_bits(), value.to_bits());
            samples.insert(value.to_bits());
        }
        assert!(samples.len() > 4000);
    }
}

#[test]
fn the_dependency_update_changes_some_samples() {
    assert!((0..32).any(|seed| before(seed).to_bits() != after(seed).to_bits()));
}
