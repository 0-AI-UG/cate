# External Skills install fixture

This opt-in test uses real unauthenticated GitHub HTTPS and a private
native runtime. It exercises the admitted source registration, catalog
refresh, trusted install, repeated install, and removal after the source
is retired. It downloads the skill's complete two-file bundle and checks
both published files and their ownership record.

```sh
cargo test --locked -p cate-engine --test files \
  live_registered_catalog_download_publishes_exact_pinned_bundle \
  -- --ignored --exact --nocapture
```

The fixture uses `anthropics/skills` at commit
`e4bb5d960d87126ff3b3a8af1a104b7db67560ba` and tree
`d495c40fdd16cfe817a71aa05ecc1969ba98e925`. The selected
directory is `skills/brand-guidelines`. The test publishes the upstream
license alongside the skill and removes both with the installation. The
fixture retains only identity pins in the repository.
[Pinned source directory](https://github.com/anthropics/skills/tree/e4bb5d960d87126ff3b3a8af1a104b7db67560ba/skills/brand-guidelines)

| File | Git blob ID | SHA-256 |
| --- | --- | --- |
| `SKILL.md` | `47c72c607bdb5dd81bdea5de2b5e4f3992a5fd59` | `1120b3769e2985cefb3d25be981b1f914abeba57ae079b83c20c666c164fa9fe` |
| `LICENSE.txt` | `4f881c52d1f72f4cfb720e339e2d35c3058d01a9` | `bc6b3af2f331cbc7fb0da1344efb2cbe5877a31498b4d70dbc7000f3405a1362` |
