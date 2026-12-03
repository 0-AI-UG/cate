# Isolated Servo host dependency notices

The Servo host notice manifest pins supplemental notice files by package
version, upstream source URL and SHA-256. The collector uses compiler artifacts
from the host build to select versions. It includes license or notice files
from the package where present and points to the accompanying corresponding
sources for packages already covered in that archive.

Some published dependencies omit a license file from both the crate archive
and the tagged upstream sources. The retained release manifests record the
published license selection and any declared authors. Build Parallel and
nom-rfc8288 use the retained SPDX Apache-2.0 terms, one of the licenses declared
by each published package. The standalone SPDX MIT terms accompany the release
manifests for GLSL Optimizer's Rust wrapper, malloc_buf and void. Those upstream
releases provide author attribution in their manifests. The retained SPDX
terms preserve the template copyright line as published by SPDX.

The crate archive for malloc_buf predates Cargo's commit metadata. Its Rust
source matches release tag `0.0.6` at commit
`a7811e5f4c6f9685dd57ad9bfe34e9bf6b0ba4f9`. The release manifest for void
matches its crate archive and tag `1.0.2` at commit
`ab2f4dbb7c95c144ccba2fa8afd11e155aa91133`.

The archived GLSL Optimizer notice matches the pinned optimizer submodule.
The archived mozjs normalizer data identifies itself as ICU4X data and declares
Unicode-3.0. The two adjacent ICU4X packages in the exact mozjs release commit
carry byte-identical Unicode License V3 texts. The manifest pins one of those
copies.
