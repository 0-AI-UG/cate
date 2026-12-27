use super::*;
use cate_client::FileConnection;
use image::ImageEncoder;

#[test]
fn repository_raster_sniffing_rejects_text_and_short_bytes() {
    assert!(decode_repository_image(b"hello world".to_vec()).is_none());
    assert!(decode_repository_image(vec![1, 2]).is_none());
}

fn image_capture(path: FilePath) -> (PreviewResources, Read) {
    let mut files = FileConnection::default();
    let attachment = files.attach().unwrap();
    let id = files.read_owned(path.clone(), MAX_IMAGE_BYTES).unwrap();
    let scope = Arc::new(Scope {
        attachment,
        path: path.clone(),
        text: None,
        read: None,
    });
    let preview = PreviewResources {
        scope: Some(Arc::clone(&scope)),
        resources: vec![Resource::new(OPEN_IMAGE_KEY.into(), path)],
        ..PreviewResources::default()
    };
    let read = Read {
        scope,
        index: 0,
        version: None,
        id,
    };
    (preview, read)
}

#[test]
fn initial_image_preview_read_failure_leaves_the_loading_state() {
    let path = FilePath::Utf8("photo.png".into());
    let (mut preview, read) = image_capture(path.clone());
    assert!(matches!(preview.open_image(), ImagePreview::Loading));
    let response = FileReadResult {
        attachment: read.scope.attachment,
        read: read.id,
        path,
        result: Err(FileReadFailure::Remote(cate_protocol::RpcError {
            code: RpcErrorCode::Internal,
            message: "Remote unavailable".into(),
        })),
    };
    preview.complete_read(read, response);
    assert!(matches!(preview.open_image(), ImagePreview::Unavailable));
}

#[tokio::test]
async fn editor_image_preview_accepts_valid_captured_png_with_a_jpeg_name() {
    let path = FilePath::Utf8("wrong-extension.jpg".into());
    let (mut preview, read) = image_capture(path.clone());
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(&[3, 10, 250, 255], 1, 1, image::ExtendedColorType::Rgba8)
        .unwrap();
    assert!(decode_repository_image(bytes.clone()).is_some());

    let response = FileReadResult {
        attachment: read.scope.attachment,
        read: read.id,
        path,
        result: Ok(FileBytes {
            sha256: cate_foundation::sha256_reader(bytes.as_slice()).unwrap().1,
            bytes,
        }),
    };
    preview.complete_read(read, response);
    let job = preview
        .job
        .as_mut()
        .expect("the active capture schedules decoding");
    let result = tokio::time::timeout(Duration::from_secs(5), &mut job.result)
        .await
        .expect("the decoder finishes")
        .expect("the decoder returns a result");
    preview.complete_job(Some(result));

    let ImagePreview::Ready(image) = preview.open_image() else {
        panic!("a valid captured PNG should still preview after a filename-only change");
    };
    assert_eq!(image.as_bytes(0).unwrap(), [250, 10, 3, 255]);
}

#[tokio::test]
async fn editor_preview_recognizes_svg_from_captured_workspace_bytes() {
    let path = FilePath::Utf8("wrong-extension.png".into());
    let (mut preview, read) = image_capture(path.clone());
    let bytes = br##"<?xml version="1.0"?>
<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1">
  <rect x="0" y="0" width="1" height="1" fill="#030afa"/>
</svg>"##;
    let response = FileReadResult {
        attachment: read.scope.attachment,
        read: read.id,
        path,
        result: Ok(FileBytes {
            sha256: cate_foundation::sha256_reader(bytes.as_slice()).unwrap().1,
            bytes: bytes.to_vec(),
        }),
    };
    preview.complete_read(read, response);
    let job = preview
        .job
        .as_mut()
        .expect("the active capture schedules decoding");
    let result = tokio::time::timeout(Duration::from_secs(5), &mut job.result)
        .await
        .expect("the decoder finishes")
        .expect("the decoder returns a result");
    preview.complete_job(Some(result));

    let ImagePreview::Ready(image) = preview.open_image() else {
        panic!("captured SVG should choose its decoder from content");
    };
    assert_eq!(image.as_bytes(0).unwrap(), [250, 10, 3, 255]);
}

#[test]
#[ignore = "gap: media-profile-large-png-preview"]
fn native_editor_decodes_the_legacy_full_size_media_profile_pngs() {
    fn encode_png(width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(pixels, width, height, image::ExtendedColorType::Rgb8)
            .unwrap();
        bytes
    }

    let small = encode_png(80, 60, &[3, 10, 250].repeat(80 * 60));
    let control = decode_image(ImageFormat::Png, small).expect("native PNG decoder control");
    assert_eq!(u32::from(control.size(0).width), 80);
    assert_eq!(u32::from(control.size(0).height), 60);
    assert_eq!(&control.as_bytes(0).unwrap()[..4], &[250, 10, 3, 255]);

    let width = 2048;
    let height = 1024;
    let pixels = (width * height) as usize;
    let solid = encode_png(width, height, &[3, 10, 250].repeat(pixels));
    let mut random = 0x4141_1013_u32;
    let noise: Vec<u8> = (0..pixels * 3)
        .map(|_| {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            random as u8
        })
        .collect();
    let noisy = encode_png(width, height, &noise);
    assert!(solid.len() < MAX_IMAGE_BYTES as usize);
    assert!(noisy.len() > MAX_IMAGE_BYTES as usize);

    let mut loaded = Vec::new();
    for (name, bytes) in [("solid", solid), ("noisy", noisy)] {
        let reference = image::load_from_memory_with_format(&bytes, ImageFormat::Png).unwrap();
        assert_eq!((reference.width(), reference.height()), (width, height));
        let encoded_size = bytes.len();
        let image = decode_image(ImageFormat::Png, bytes);
        if let Some(image) = &image {
            let frame = image.size(0);
            assert_eq!(
                (u32::from(frame.width), u32::from(frame.height)),
                (width, height)
            );
            assert_eq!(image.as_bytes(0).unwrap().len(), pixels * 4);
        }
        loaded.push(image.is_some());
        println!(
            "{name} PNG used {encoded_size} encoded bytes, accepted by native preview: {}",
            image.is_some()
        );
    }
    assert_eq!(
        loaded,
        [true, true],
        "the media profile requires both valid 2048 by 1024 PNGs to preview"
    );
}

#[tokio::test]
async fn markdown_preview_reads_the_runtime_image_and_retires_its_attachment_cache() {
    use cate_client::{DocumentConnectionState, TrustState};
    use cate_desktop::{LocalRuntimeJobs, open_local_workspace};
    use cate_foundation::{
        paths::{DataPaths, WorkspacePaths},
        prepare_private_directory,
    };
    use cate_protocol::ClientDeclaration;
    use cate_test_support::{FixtureProcess, TestRun};
    use std::{fs, path::Path, process::Command};
    use tokio::time::{sleep, timeout};

    timeout(Duration::from_secs(20), async {
        let run = TestRun::new_in(Path::new("/tmp")).unwrap();
        let data = DataPaths::new(&run.root().join("d")).unwrap();
        let project = run.root().join("p");
        let markdown: Arc<str> =
            Arc::from("![logo](docs/logo.png) ![web](https://fixture.invalid/logo.png)");
        let png = |color: [u8; 4]| {
            let mut bytes = Vec::new();
            image::codecs::png::PngEncoder::new(&mut bytes)
                .write_image(&color, 1, 1, image::ExtendedColorType::Rgba8)
                .unwrap();
            bytes
        };
        let raster = png([13, 25, 117, 255]);
        let shadow = png([227, 7, 42, 255]);
        prepare_private_directory(&data.root).unwrap();
        prepare_private_directory(&data.device).unwrap();
        fs::create_dir_all(project.join("docs")).unwrap();
        fs::create_dir_all(data.device.join("docs")).unwrap();
        fs::write(project.join("README.md"), markdown.as_ref()).unwrap();
        fs::write(project.join("docs/logo.png"), &raster).unwrap();
        fs::write(data.device.join("docs/logo.png"), &shadow).unwrap();

        let paths = WorkspacePaths::new(&project, &data).unwrap();
        let engine = std::path::PathBuf::from(
            std::env::var_os("CATE_TEST_ENGINE").expect("inject a private fixture engine"),
        );
        let mut runtime = FixtureProcess::spawn(
            Command::new(&engine)
                .env_clear()
                .arg("serve")
                .arg(paths.workspace())
                .arg("--data-root")
                .arg(paths.data_root())
                .current_dir(run.root()),
        )
        .unwrap();
        let ready = runtime.read_json("").await.unwrap();
        assert_eq!(ready["runtime_id"], paths.runtime_id());

        let jobs = LocalRuntimeJobs::new();
        let mut job = jobs.reserve(&paths).unwrap();
        let mut client = open_local_workspace(
            &paths,
            &engine,
            run.root().join("recovery"),
            ClientDeclaration {
                kind: Default::default(),
                public_key: vec![93],
                name: "private Markdown preview".into(),
                features: vec![],
            },
            &mut job,
            Duration::from_secs(10),
        )
        .await
        .unwrap();
        assert!(
            job.pid().unwrap().is_none(),
            "must attach to the ready fixture"
        );
        while !client
            .session()
            .trust()
            .is_some_and(|trust| trust.state() == TrustState::AwaitingDecision)
            || client.session().core().state() != DocumentConnectionState::Live
        {
            client.step().await.unwrap();
        }
        client.decide_trust(true).unwrap();
        while !client.session().workspace_ready() {
            client.step().await.unwrap();
        }

        let source = FilePath::UnixBytes(b"README.md".to_vec());
        let mut preview = PreviewResources::default();
        let image = loop {
            let images = preview.reconcile(
                &mut client,
                FilesView::new(1),
                Some(PreviewSource::Markdown(&source, &markdown)),
            );
            if let Some(image) = images.get("docs/logo.png") {
                assert_eq!(images.len(), 1);
                break Arc::clone(image);
            }
            tokio::select! {
                result = client.step() => { result.unwrap(); }
                _ = sleep(Duration::from_millis(10)) => {}
            }
        };
        assert_eq!(image.frame_count(), 1);
        assert_eq!(image.as_bytes(0), Some([117, 25, 13, 255].as_slice()));
        assert_eq!(
            preview.scope.as_ref().map(|scope| scope.attachment),
            client.session().files().attachment()
        );
        assert_eq!(fs::read(data.device.join("docs/logo.png")).unwrap(), shadow);

        let released = Arc::downgrade(&image);
        drop(image);
        assert!(
            preview
                .reconcile(&mut client, FilesView::new(1), None)
                .is_empty()
        );
        assert!(preview.scope.is_none());
        assert!(released.upgrade().is_none());
    })
    .await
    .expect("private Markdown preview fixture deadline");
}
