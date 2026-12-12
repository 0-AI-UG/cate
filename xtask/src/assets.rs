use crate::{Result, json_file, root};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    fs,
    path::{Component, Path},
};

#[cfg(target_os = "macos")]
pub(crate) mod icon;
mod pdf;
pub(crate) use pdf::check_pdf;
#[cfg(target_os = "macos")]
pub(crate) use pdf::{PdfAssetBundle, check_pdf_for_host, copy_pdf_for_host};

#[derive(Deserialize)]
pub(crate) struct Manifest {
    pub schema: u32,
    pub assets: Vec<Asset>,
    pub pending: Vec<String>,
}
#[derive(Deserialize)]
pub(crate) struct Asset {
    pub path: String,
    pub sha256: String,
    pub source: String,
    pub license: String,
    pub license_file: String,
    pub license_sha256: String,
}

pub(crate) fn safe_path_at(base: &Path, name: &str) -> Result<std::path::PathBuf> {
    let path = Path::new(name);
    if path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!("asset path must be checkout-relative: {name}").into());
    }
    let path = base.join(path).canonicalize()?;
    if !path.starts_with(base.canonicalize()?) {
        return Err(format!("asset escapes checkout: {name}").into());
    }
    Ok(path)
}

pub fn check(require_complete: bool) -> Result {
    let manifest: Manifest = serde_json::from_value(json_file("assets/manifest.json")?)?;
    let base = root();
    check_manifest(&base, &manifest, require_complete)?;
    #[cfg(unix)]
    if !manifest.pending.iter().any(|entry| entry == "skills") {
        cate_foundation::bundled_engine_assets(&base)
            .map_err(|error| -> Box<dyn std::error::Error> { error })?;
    }
    Ok(())
}

fn check_manifest(base: &Path, manifest: &Manifest, require_complete: bool) -> Result {
    if manifest.schema != 2 {
        return Err("unsupported asset manifest schema".into());
    }
    let mut seen = HashSet::new();
    for asset in &manifest.assets {
        if !seen.insert(&asset.path) {
            return Err(format!("duplicate asset {}", asset.path).into());
        }
        if !asset.source.starts_with("https://") || asset.license.trim().is_empty() {
            return Err(format!("asset {} lacks source/license metadata", asset.path).into());
        }
        let license = fs::read(safe_path_at(base, &asset.license_file)?)?;
        if cate_foundation::sha256_hex(&license) != asset.license_sha256 {
            return Err(format!("asset license digest mismatch: {}", asset.license_file).into());
        }
        let bytes = fs::read(safe_path_at(base, &asset.path)?)?;
        let actual = cate_foundation::sha256_hex(&bytes);
        if actual != asset.sha256 {
            return Err(format!("asset digest mismatch: {}", asset.path).into());
        }
    }
    println!(
        "Verified {} assets; {} native asset groups pending",
        manifest.assets.len(),
        manifest.pending.len()
    );
    if require_complete && (!manifest.pending.is_empty() || manifest.assets.is_empty()) {
        return Err(
            "release assets are incomplete; populate the pinned manifest before packaging".into(),
        );
    }
    Ok(())
}

pub fn inventory(require_complete: bool) -> Result {
    check_inventory(
        &root(),
        &json_file("fixtures/coverage/workflows.json")?,
        require_complete,
    )
}

fn source_location(value: &serde_json::Value) -> Option<(u64, u64)> {
    let line = value["line"].as_u64()?;
    let column = value["column"].as_u64()?;
    (line > 0 && column > 0).then_some((line, column))
}

fn is_test_attribute(attribute: &syn::Attribute) -> bool {
    if attribute.path().is_ident("test") {
        return matches!(attribute.meta, syn::Meta::Path(_));
    }
    let mut segments = attribute.path().segments.iter();
    segments
        .next()
        .is_some_and(|segment| segment.ident == "tokio")
        && segments
            .next()
            .is_some_and(|segment| segment.ident == "test")
        && segments.next().is_none()
        && !matches!(attribute.meta, syn::Meta::NameValue(_))
}

fn collect_test_declarations(
    path: &str,
    items: &[syn::Item],
    at_file_root: bool,
    declarations: &mut HashMap<String, Option<String>>,
) {
    for item in items {
        match item {
            syn::Item::Fn(function) => {
                let name = function.sig.ident.to_string();
                // These file-root entry points use an explicit native fixture.
                let native_gate = at_file_root
                    && matches!(
                        (path, name.as_str()),
                        (
                            "xtask/src/native_window.rs",
                            "verify_browser_library"
                                | "verify_browser_wheel_routing"
                                | "verify_browser_title_drag"
                                | "verify_browser_address_drag"
                                | "verify_browser_tab_close"
                                | "verify_dock"
                                | "verify_file_drop"
                                | "verify_files"
                                | "verify_markdown_preview"
                                | "verify_pdf"
                                | "verify_relations"
                                | "verify_review"
                                | "verify_shell"
                                | "verify_app_shell"
                                | "verify_terminal_link"
                                | "verify_workspace"
                        ) | ("xtask/src/testing.rs", "bonjour")
                            | (
                                "xtask/tests/phase2_desktop_panels.rs",
                                "closing_a_native_editor_handles_clean_cancel_and_discard"
                            )
                            | (
                                "crates/cate-desktop/tests/phase4_browser_workspace_upload.rs",
                                "mounted_browser_upload_sends_the_exact_workspace_file"
                            )
                            | (
                                "crates/cate-browser/tests/phase2_browser_ax_controls.rs",
                                "native_pointer_activates_a_boxless_checkbox_through_its_wrapping_label"
                                    | "native_pointer_activates_a_transparent_checkbox_through_its_associated_label"
                            )
                            | (
                                "crates/cate-desktop/tests/phase2_loading_status.rs",
                                "mounted_spinner_animates_and_stops_under_the_process_reduce_motion_preference"
                                    | "mounted_shimmer_text_keeps_its_tint_when_animation_is_inactive"
                                    | "mounted_shimmer_text_paints_tinted_and_default_highlights"
                            )
                            | (
                                "crates/cate-desktop/tests/phase2_canvas_capture.rs",
                                "mounted_canvas_omits_recent_screenshots_without_the_capture_capability"
                            )
                            | (
                                "crates/cate-desktop/tests/phase2_panel_error_isolation.rs",
                                "mounted_browser_retries_its_inline_failure_without_replacing_the_sibling"
                            )
                            | (
                                "crates/cate-desktop/tests/phase2_desktop_startup_performance.rs",
                                "signed_development_startup_leaves_the_legacy_usage_queue_untouched"
                            )
                            | (
                                "crates/cate-desktop/tests/phase2_idle_work.rs",
                                "native_idle_calibration_distinguishes_composition_from_cpu_redraws"
                            )
                            | (
                                "xtask/tests/phase3_active_canvas_shortcut.rs",
                                "returning_to_a_canvas_restores_its_remembered_zoom_and_terminal_position"
                                    | "command_t_creates_a_terminal_only_on_the_active_secondary_canvas"
                            )
                            | (
                                "xtask/tests/phase3_provider_settings.rs",
                                "mounted_providers_keep_seven_compact_hook_control_groups"
                            )
                            | (
                                "xtask/tests/phase2_desktop_relations.rs",
                                "focused_canvas_node_exposes_a_grip_for_its_shown_panel"
                            )
                            | (
                                "crates/cate-desktop/tests/phase2_shared_primitives.rs",
                                "mounted_settings_names_the_dialog_and_owns_its_dismiss_button"
                                    | "mounted_dialogs_dismiss_from_outside_and_escape_in_creation_order"
                                    | "mounted_tooltip_reflows_when_its_action_shortcut_changes_or_clears"
                                    | "mounted_tooltip_positioner_keeps_all_four_edges_inside_the_window"
                                    | "mounted_tooltip_positioner_flips_when_the_window_is_resized"
                            )
                    );
                // These exact file-root tests are selected by test-installed-agents.
                let installed_gate = at_file_root
                    && matches!(
                        (path, name.as_str()),
                        (
                            "crates/cate-engine/tests/provider_contracts/installed_codex/interactive.rs",
                            "installed_codex_accepts_typed_control_c_and_keeps_its_interactive_session"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_codex/edits.rs",
                            "installed_codex_records_its_native_edit"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_codex/approval.rs",
                            "installed_codex_resolves_its_approval_configuration"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_codex/bootstrap.rs",
                            "installed_codex_remote_bootstrap_failure_returns_to_the_manual_shell"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_codex/bootstrap.rs",
                            "installed_codex_remote_bootstrap_failure_exits_the_direct_native_pty"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_codex/bootstrap.rs",
                            "installed_codex_startup_update_completes_and_returns_to_the_manual_shell"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_codex/bootstrap.rs",
                            "installed_codex_startup_update_interrupt_returns_to_the_manual_shell"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_codex/bootstrap.rs",
                            "installed_codex_startup_update_completes_and_exits_the_direct_native_pty"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_codex/auth_cli.rs",
                            "installed_codex_switches_between_local_subscription_and_api_credentials"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_codex/auth_cli.rs",
                            "installed_codex_recognizes_login_flags_and_reports_its_isolated_signed_out_home"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_opencode.rs",
                            "installed_opencode_interrupts_an_interactive_turn"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_opencode/edits.rs",
                            "installed_opencode_records_its_native_edit"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_grok.rs",
                            "installed_grok_resumes_across_a_runtime_restart"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_grok/edits.rs",
                            "installed_grok_records_its_native_edits"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_pi.rs",
                            "installed_pi_authenticates_its_native_session_hook"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_pi/attachments.rs",
                            "installed_pi_delivers_a_queued_attachment_for_its_exact_turn"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_pi/edits.rs",
                            "installed_pi_records_its_native_edits"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_pi/setup_login.rs",
                            "installed_pi_setup_accepts_login_text_without_submitting_or_contacting_a_model"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_pi/reload.rs",
                            "installed_pi_reloads_its_extension_and_keeps_native_session_until_process_exit"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_pi/compaction.rs",
                            "installed_pi_keeps_manual_compaction_busy_and_recovers_after_success_and_failure"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_pi/opt_out.rs",
                            "installed_pi_runs_without_the_bridge_outside_cate_with_hooks_off_and_before_project_approval"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_pi/retry.rs",
                            "installed_pi_keeps_one_busy_turn_across_recovered_and_exhausted_retries"
                        ) | (
                            "crates/cate-engine/tests/provider_contracts/installed_claude.rs",
                            "installed_claude_records_its_native_edit"
                        )
                    );
                let ignore = function
                    .attrs
                    .iter()
                    .find(|attr| attr.path().is_ident("ignore"));
                // This gate is opt-in through xtask test-native while grouped
                // Files search results are still pending.
                if at_file_root
                    && path == "xtask/src/native_window.rs"
                    && name == "verify_file_search_groups"
                {
                    declarations.insert(name, Some("workspace-search-file-groups".into()));
                } else if native_gate
                    || (function.attrs.iter().any(is_test_attribute)
                        && (ignore.is_none() || installed_gate))
                {
                    declarations.insert(name, None);
                } else if function.attrs.iter().any(is_test_attribute)
                    && let Some(syn::Meta::NameValue(ignore)) = ignore.map(|attr| &attr.meta)
                    && let syn::Expr::Lit(reason) = &ignore.value
                    && let syn::Lit::Str(reason) = &reason.lit
                    && let Some(gap) = reason.value().strip_prefix("gap: ")
                    && !gap.trim().is_empty()
                {
                    declarations.insert(name, Some(gap.to_owned()));
                }
            }
            syn::Item::Mod(module) => {
                if let Some((_, items)) = &module.content {
                    collect_test_declarations(path, items, false, declarations);
                }
            }
            _ => {}
        }
    }
}

fn test_reference<'a>(
    base: &Path,
    reference: &'a serde_json::Value,
    allow_gap: bool,
    declarations: &mut HashMap<&'a str, HashMap<String, Option<String>>>,
) -> Result {
    let path = reference["path"]
        .as_str()
        .ok_or("test reference lacks path")?;
    let test = reference["test"]
        .as_str()
        .ok_or("test reference lacks name")?;
    let gap = match reference.get("gap") {
        None => None,
        Some(anchor) if allow_gap => Some(
            anchor
                .as_str()
                .filter(|anchor| !anchor.trim().is_empty())
                .ok_or("test reference lacks a gap anchor")?,
        ),
        Some(_) => return Err("only a pending scenario may reference a gap test".into()),
    };
    let tests = match declarations.entry(path) {
        Entry::Occupied(entry) => entry.into_mut(),
        Entry::Vacant(entry) => {
            let text = fs::read_to_string(safe_path_at(base, path)?)?;
            let file = syn::parse_file(&text)
                .map_err(|error| format!("cannot parse inventory test file {path}: {error}"))?;
            let mut tests = HashMap::new();
            collect_test_declarations(path, &file.items, true, &mut tests);
            entry.insert(tests)
        }
    };
    if tests.get(test).map(|test_gap| test_gap.as_deref()) != Some(gap) {
        return Err(format!(
            "referenced test {path}::{test} has no declaration matching its inventory disposition"
        )
        .into());
    }
    Ok(())
}

fn check_inventory(base: &Path, value: &serde_json::Value, require_complete: bool) -> Result {
    if value["schema"] != 2 {
        return Err("unsupported inventory schema".into());
    }
    let revisions = value["source_snapshots"]
        .as_array()
        .filter(|refs| !refs.is_empty())
        .ok_or("missing source snapshot revisions")?;
    if revisions.iter().any(|revision| {
        revision.as_str().is_none_or(|revision| {
            revision.len() != 40 || !revision.bytes().all(|b| b.is_ascii_hexdigit())
        })
    }) {
        return Err("invalid source snapshot revision".into());
    }
    let entries = value["workflows"]
        .as_array()
        .ok_or("missing workflows array")?;
    if entries.is_empty() {
        return Err("behavioral inventory cannot be empty".into());
    }
    let mut seen = HashSet::new();
    let mut test_declarations = HashMap::new();
    let mut pending = 0;
    let mut declarations = 0;
    let mut replacements = 0;
    let mut exclusions = 0;
    for entry in entries {
        let id = entry["id"].as_str().ok_or("inventory entry lacks ID")?;
        if !seen.insert(id) {
            return Err(format!("duplicate inventory ID {id}").into());
        }
        let hash = entry["source_sha256"]
            .as_str()
            .ok_or("missing source digest")?;
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("invalid source digest for {id}").into());
        }
        if !revisions.contains(&entry["source_ref"]) {
            return Err(format!("unrecognized source snapshot for {id}").into());
        }
        let source = entry["source_scenarios"]
            .as_array()
            .filter(|source| !source.is_empty())
            .ok_or_else(|| format!("missing source scenarios for {id}"))?;
        let mut locations = HashSet::new();
        for scenario in source {
            if scenario["registration"].as_str().is_none_or(str::is_empty)
                || (scenario["title"].as_str().is_none()
                    && scenario["title_expression"]
                        .as_str()
                        .is_none_or(str::is_empty))
            {
                return Err(format!("invalid source scenario in {id}").into());
            }
            let at = source_location(scenario)
                .ok_or_else(|| format!("invalid source scenario location in {id}"))?;
            if !locations.insert(at) {
                return Err(format!("duplicate source scenario in {id} at {at:?}").into());
            }
        }
        declarations += locations.len();
        let scenarios = entry["scenarios"]
            .as_array()
            .ok_or("missing scenario references")?;
        let mut mapped = HashSet::new();
        let mut excluded = HashSet::new();
        for scenario in scenarios {
            let at = source_location(&scenario["source"])
                .filter(|at| locations.contains(at))
                .ok_or_else(|| format!("unknown source scenario for {id}"))?;
            if let Some(reason) = scenario.get("exclusion") {
                if reason
                    .as_str()
                    .is_none_or(|reason| reason.trim().is_empty())
                    || scenario.get("path").is_some()
                    || scenario.get("test").is_some()
                    || scenario.get("gap").is_some()
                    || mapped.contains(&at)
                    || !excluded.insert(at)
                {
                    return Err(
                        format!("invalid product-scope exclusion for {id} at {at:?}").into(),
                    );
                }
            } else {
                if excluded.contains(&at) {
                    return Err(format!("conflicting dispositions for {id} at {at:?}").into());
                }
                test_reference(
                    base,
                    scenario,
                    entry["status"] == "pending",
                    &mut test_declarations,
                )?;
                mapped.insert(at);
            }
        }
        if let Some(tests) = entry.get("foundation_tests") {
            for reference in tests
                .as_array()
                .ok_or("invalid foundation test references")?
            {
                test_reference(base, reference, false, &mut test_declarations)?;
            }
        }
        replacements += mapped.len();
        exclusions += excluded.len();
        match entry["status"].as_str() {
            Some("pending") => pending += 1,
            Some("excluded") => {
                if entry["reason"]
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .is_empty()
                {
                    return Err(format!(
                        "excluded scenario {id} lacks an explicit product-scope reason"
                    )
                    .into());
                }
            }
            Some("covered") => {
                if entry["owner"].as_str().unwrap_or_default().is_empty()
                    || entry["suite"].as_str().unwrap_or_default().is_empty()
                {
                    return Err(format!("covered scenario {id} lacks ownership/suite").into());
                }
                if mapped.len() + excluded.len() != locations.len()
                    || entry["targets"].as_array().is_none_or(Vec::is_empty)
                {
                    return Err(format!(
                        "covered workflow {id} has missing dispositions or targets"
                    )
                    .into());
                }
            }
            _ => return Err(format!("unknown inventory status for {id}").into()),
        }
    }
    println!(
        "Inventory: {declarations} declarations in {} source test files, {replacements} with replacements and {exclusions} with scenario exclusions. {pending} workflows pending review.",
        entries.len()
    );
    if require_complete && pending != 0 {
        return Err(format!(
            "{pending} inventory entries remain pending; production cut is blocked"
        )
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cate_test_support::TestRun;
    use serde_json::json;

    #[test]
    fn legacy_workflow_completion_requires_every_source_scenario_to_be_linked() {
        let run = TestRun::new().unwrap();
        fs::write(
            run.root().join("replacement.rs"),
            "#[test]\nfn ported() {}\n",
        )
        .unwrap();
        let revision = "a".repeat(40);
        let mut inventory = json!({
            "schema": 2,
            "source_snapshots": [revision],
            "workflows": [{
                "id": "legacy.test.ts",
                "source_ref": revision,
                "source_sha256": "b".repeat(64),
                "status": "pending",
                "owner": "cate-client",
                "suite": "integration",
                "targets": ["macOS"],
                "source_scenarios": [
                    {"line": 1, "column": 1, "title": "first", "registration": "test"},
                    {"line": 2, "column": 1, "title": "second", "registration": "test"}
                ],
                "scenarios": [
                    {"source": {"line": 1, "column": 1}, "path": "replacement.rs", "test": "ported"}
                ]
            }]
        });
        check_inventory(run.root(), &inventory, false).unwrap();
        assert!(check_inventory(run.root(), &inventory, true).is_err());
        inventory["workflows"][0]["status"] = json!("covered");
        assert!(check_inventory(run.root(), &inventory, false).is_err());
        inventory["workflows"][0]["scenarios"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "source": {"line": 2, "column": 1},
                "exclusion": "The retired widget is outside the documented product scope."
            }));
        check_inventory(run.root(), &inventory, true).unwrap();
        inventory["workflows"][0]["scenarios"][0]["test"] = json!("absent");
        assert!(check_inventory(run.root(), &inventory, true).is_err());
        inventory["workflows"][0]["scenarios"][0]["test"] = json!("ported");
        inventory["workflows"][0]["source_scenarios"][1]["line"] = json!(1);
        assert!(check_inventory(run.root(), &inventory, true).is_err());
    }

    #[test]
    fn inventory_links_gap_tests_only_to_pending_scenarios_with_the_matching_anchor() {
        let run = TestRun::new().unwrap();
        fs::write(
            run.root().join("replacement.rs"),
            "#[test] #[ignore = \"gap: missing-browser-locator\"] fn ported() {}",
        )
        .unwrap();
        let revision = "a".repeat(40);
        let mut inventory = json!({
            "schema": 2,
            "source_snapshots": [revision],
            "workflows": [{
                "id": "browser.test.ts",
                "source_ref": revision,
                "source_sha256": "b".repeat(64),
                "status": "pending",
                "owner": "cate-desktop",
                "suite": "integration",
                "targets": ["macOS"],
                "source_scenarios": [
                    {"line": 1, "column": 1, "title": "locator", "registration": "test"}
                ],
                "scenarios": [{
                    "source": {"line": 1, "column": 1},
                    "path": "replacement.rs",
                    "test": "ported",
                    "gap": "missing-browser-locator"
                }]
            }]
        });
        check_inventory(run.root(), &inventory, false).unwrap();
        assert!(check_inventory(run.root(), &inventory, true).is_err());

        inventory["workflows"][0]["status"] = json!("covered");
        assert!(check_inventory(run.root(), &inventory, false).is_err());

        inventory["workflows"][0]["status"] = json!("pending");
        let scenario = &mut inventory["workflows"][0]["scenarios"][0];
        scenario["gap"] = json!("wrong-anchor");
        assert!(check_inventory(run.root(), &inventory, false).is_err());

        inventory["workflows"][0]["scenarios"][0]
            .as_object_mut()
            .unwrap()
            .remove("gap");
        assert!(check_inventory(run.root(), &inventory, false).is_err());
    }

    #[test]
    fn inventory_requires_test_attributes_on_declared_functions() {
        let run = TestRun::new().unwrap();
        let path = "replacement.rs";
        fs::write(
            run.root().join(path),
            r##"
                mod tests {
                    #[test]
                    fn ordinary() {}

                    #[cfg(unix)]
                    #[tokio::test(
                        start_paused = true
                    )]
                    async fn asynchronous() {}

                    #[test]
                    #[ignore = "subprocess entry point"]
                    fn fixture_entry() {}

                    fn helper() {
                        #[test]
                        fn local() {}
                    }
                }
                // #[test] fn line_comment() {}
                /* #[test] fn block_comment() {} */
                const EXAMPLE: &str = r#"#[test] fn example() {}"#;
                macro_rules! generate {
                    () => { #[test] fn macro_tokens() {} };
                }
                impl Example {
                    #[test]
                    fn method() {}
                }
                #[other::test]
                fn unknown_attribute() {}
            "##,
        )
        .unwrap();
        let references = [
            ("ordinary", true),
            ("asynchronous", true),
            ("fixture_entry", false),
            ("helper", false),
            ("local", false),
            ("line_comment", false),
            ("block_comment", false),
            ("example", false),
            ("macro_tokens", false),
            ("method", false),
            ("unknown_attribute", false),
        ]
        .map(|(name, expected)| (json!({"path": path, "test": name}), expected));
        let mut declarations = HashMap::new();
        for (reference, expected) in &references {
            assert_eq!(
                test_reference(run.root(), reference, false, &mut declarations).is_ok(),
                *expected,
                "{reference}"
            );
        }
    }

    #[test]
    fn inventory_accepts_only_the_exact_registered_native_exceptions() {
        let run = TestRun::new().unwrap();
        let native = "xtask/src/native_window.rs";
        let native_testing = "xtask/src/testing.rs";
        let installed = "crates/cate-engine/tests/provider_contracts/installed_opencode.rs";
        let interrupt = "installed_opencode_interrupts_an_interactive_turn";
        let pi = "crates/cate-engine/tests/provider_contracts/installed_pi.rs";
        let attachments = "crates/cate-engine/tests/provider_contracts/installed_pi/attachments.rs";
        let pi_session = "installed_pi_authenticates_its_native_session_hook";
        let pi_attachment = "installed_pi_delivers_a_queued_attachment_for_its_exact_turn";
        let edits = "crates/cate-engine/tests/provider_contracts/installed_pi/edits.rs";
        let pi_edit = "installed_pi_records_its_native_edits";
        let reload = "crates/cate-engine/tests/provider_contracts/installed_pi/reload.rs";
        let retry = "crates/cate-engine/tests/provider_contracts/installed_pi/retry.rs";
        let pi_retry = "installed_pi_keeps_one_busy_turn_across_recovered_and_exhausted_retries";
        let pi_reload =
            "installed_pi_reloads_its_extension_and_keeps_native_session_until_process_exit";
        let additional_native_tests = [
            (
                "xtask/tests/phase3_provider_settings.rs",
                "mounted_providers_keep_seven_compact_hook_control_groups",
            ),
            (
                "xtask/tests/phase3_active_canvas_shortcut.rs",
                "returning_to_a_canvas_restores_its_remembered_zoom_and_terminal_position",
            ),
            (
                "xtask/tests/phase3_active_canvas_shortcut.rs",
                "command_t_creates_a_terminal_only_on_the_active_secondary_canvas",
            ),
            (
                "xtask/tests/phase2_desktop_relations.rs",
                "focused_canvas_node_exposes_a_grip_for_its_shown_panel",
            ),
            (
                "crates/cate-desktop/tests/phase2_desktop_startup_performance.rs",
                "signed_development_startup_leaves_the_legacy_usage_queue_untouched",
            ),
            (
                "crates/cate-desktop/tests/phase2_idle_work.rs",
                "native_idle_calibration_distinguishes_composition_from_cpu_redraws",
            ),
            (
                "crates/cate-desktop/tests/phase2_shared_primitives.rs",
                "mounted_settings_names_the_dialog_and_owns_its_dismiss_button",
            ),
            (
                "crates/cate-desktop/tests/phase2_shared_primitives.rs",
                "mounted_dialogs_dismiss_from_outside_and_escape_in_creation_order",
            ),
            (
                "crates/cate-desktop/tests/phase2_shared_primitives.rs",
                "mounted_tooltip_reflows_when_its_action_shortcut_changes_or_clears",
            ),
            (
                "crates/cate-desktop/tests/phase2_shared_primitives.rs",
                "mounted_tooltip_positioner_keeps_all_four_edges_inside_the_window",
            ),
            (
                "crates/cate-desktop/tests/phase2_shared_primitives.rs",
                "mounted_tooltip_positioner_flips_when_the_window_is_resized",
            ),
            (
                "crates/cate-browser/tests/phase2_browser_ax_controls.rs",
                "native_pointer_activates_a_boxless_checkbox_through_its_wrapping_label",
            ),
            (
                "crates/cate-browser/tests/phase2_browser_ax_controls.rs",
                "native_pointer_activates_a_transparent_checkbox_through_its_associated_label",
            ),
        ];
        let additional_native_source = additional_native_tests
            .iter()
            .map(|(_, name)| format!("#[test]\n#[ignore]\nfn {name}() {{}}\n"))
            .collect::<String>();
        let additional_installed_tests = [
            (
                "crates/cate-engine/tests/provider_contracts/installed_grok.rs",
                "installed_grok_resumes_across_a_runtime_restart",
            ),
            (
                "crates/cate-engine/tests/provider_contracts/installed_grok/edits.rs",
                "installed_grok_records_its_native_edits",
            ),
            (
                "crates/cate-engine/tests/provider_contracts/installed_codex/interactive.rs",
                "installed_codex_accepts_typed_control_c_and_keeps_its_interactive_session",
            ),
            (
                "crates/cate-engine/tests/provider_contracts/installed_codex/edits.rs",
                "installed_codex_records_its_native_edit",
            ),
            (
                "crates/cate-engine/tests/provider_contracts/installed_codex/approval.rs",
                "installed_codex_resolves_its_approval_configuration",
            ),
            (
                "crates/cate-engine/tests/provider_contracts/installed_pi/setup_login.rs",
                "installed_pi_setup_accepts_login_text_without_submitting_or_contacting_a_model",
            ),
            (
                "crates/cate-engine/tests/provider_contracts/installed_codex/bootstrap.rs",
                "installed_codex_remote_bootstrap_failure_returns_to_the_manual_shell",
            ),
            (
                "crates/cate-engine/tests/provider_contracts/installed_codex/bootstrap.rs",
                "installed_codex_remote_bootstrap_failure_exits_the_direct_native_pty",
            ),
            (
                "crates/cate-engine/tests/provider_contracts/installed_codex/bootstrap.rs",
                "installed_codex_startup_update_completes_and_returns_to_the_manual_shell",
            ),
            (
                "crates/cate-engine/tests/provider_contracts/installed_codex/bootstrap.rs",
                "installed_codex_startup_update_interrupt_returns_to_the_manual_shell",
            ),
            (
                "crates/cate-engine/tests/provider_contracts/installed_codex/bootstrap.rs",
                "installed_codex_startup_update_completes_and_exits_the_direct_native_pty",
            ),
            (
                "crates/cate-engine/tests/provider_contracts/installed_codex/auth_cli.rs",
                "installed_codex_switches_between_local_subscription_and_api_credentials",
            ),
            (
                "crates/cate-engine/tests/provider_contracts/installed_codex/auth_cli.rs",
                "installed_codex_recognizes_login_flags_and_reports_its_isolated_signed_out_home",
            ),
            (
                "crates/cate-engine/tests/provider_contracts/installed_pi/compaction.rs",
                "installed_pi_keeps_manual_compaction_busy_and_recovers_after_success_and_failure",
            ),
            (
                "crates/cate-engine/tests/provider_contracts/installed_pi/opt_out.rs",
                "installed_pi_runs_without_the_bridge_outside_cate_with_hooks_off_and_before_project_approval",
            ),
        ];
        let additional_installed_source = additional_installed_tests
            .iter()
            .map(|(_, name)| format!("#[tokio::test]\n#[ignore]\nasync fn {name}() {{}}\n"))
            .collect::<String>();
        let native_source = r#"
            pub(crate) fn verify_workspace() {}
            pub(crate) fn verify_relations() {}
            pub(crate) fn verify_review() {}
            pub(crate) fn verify_shell() {}
            pub(crate) fn verify_app_shell() {}
            pub(crate) fn verify_browser_library() {}
            pub(crate) fn verify_browser_wheel_routing() {}
            pub(crate) fn verify_browser_title_drag() {}
            pub(crate) fn verify_browser_address_drag() {}
            pub(crate) fn verify_browser_tab_close() {}
            pub(crate) fn verify_browser_panel_dev() {}
            pub(crate) fn verify_dock() {}
            pub(crate) fn verify_files() {}
            pub(crate) fn verify_file_search_groups() {}
            pub(crate) fn verify_markdown_preview() {}
            pub(crate) fn verify_pdf() {}
            pub(crate) fn bonjour() {}
            fn unregistered_helper() {}
        "#;
        let mounted = "crates/cate-desktop/tests/phase2_loading_status.rs";
        let capture = "crates/cate-desktop/tests/phase2_canvas_capture.rs";
        let panel_recovery = "crates/cate-desktop/tests/phase2_panel_error_isolation.rs";
        let mounted_source = r#"
            #[test]
            #[ignore = "requires a native fixture"]
            fn mounted_spinner_animates_and_stops_under_the_process_reduce_motion_preference() {}
            #[test]
            #[ignore = "requires a native fixture"]
            fn mounted_shimmer_text_keeps_its_tint_when_animation_is_inactive() {}
            #[test]
            #[ignore = "requires a native fixture"]
            fn mounted_shimmer_text_paints_tinted_and_default_highlights() {}
            #[test]
            #[ignore = "requires a native fixture"]
            fn mounted_canvas_omits_recent_screenshots_without_the_capture_capability() {}
            #[test]
            #[ignore = "requires a native fixture"]
            fn mounted_browser_retries_its_inline_failure_without_replacing_the_sibling() {}
            #[test]
            #[ignore = "requires a native fixture"]
            fn unregistered_fixture() {}
        "#;
        let spinner =
            "mounted_spinner_animates_and_stops_under_the_process_reduce_motion_preference";
        let steady_shimmer = "mounted_shimmer_text_keeps_its_tint_when_animation_is_inactive";
        let active_shimmer = "mounted_shimmer_text_paints_tinted_and_default_highlights";
        let no_screenshot_shelf =
            "mounted_canvas_omits_recent_screenshots_without_the_capture_capability";
        let browser_retry =
            "mounted_browser_retries_its_inline_failure_without_replacing_the_sibling";
        let installed_source = format!("#[tokio::test]\n#[ignore]\nasync fn {interrupt}() {{}}");
        let pi_source = format!(
            "#[tokio::test]\n#[ignore]\nasync fn {pi_session}() {{}}\n\
             #[tokio::test]\n#[ignore]\nasync fn {pi_attachment}() {{}}\n\
             #[tokio::test]\n#[ignore]\nasync fn {pi_edit}() {{}}\n\
             #[tokio::test]\n#[ignore]\nasync fn {pi_reload}() {{}}\n\
             #[tokio::test]\n#[ignore]\nasync fn {pi_retry}() {{}}"
        );
        for (path, source) in [
            (native, native_source),
            (native_testing, native_source),
            ("other.rs", native_source),
            (mounted, mounted_source),
            (capture, mounted_source),
            (panel_recovery, mounted_source),
            ("other_mounted.rs", mounted_source),
            (installed, installed_source.as_str()),
            ("other_installed.rs", installed_source.as_str()),
            (pi, pi_source.as_str()),
            (attachments, pi_source.as_str()),
            (edits, pi_source.as_str()),
            (reload, pi_source.as_str()),
            (retry, pi_source.as_str()),
        ]
        .into_iter()
        .chain(additional_native_tests.map(|(path, _)| (path, additional_native_source.as_str())))
        .chain(
            additional_installed_tests
                .map(|(path, _)| (path, additional_installed_source.as_str())),
        ) {
            let path = run.root().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, source).unwrap();
        }
        let references = [
            (native, "verify_workspace", true),
            (native, "verify_relations", true),
            (native, "verify_review", true),
            (native, "verify_shell", true),
            (native, "verify_app_shell", true),
            (native, "verify_browser_library", true),
            (native, "verify_browser_wheel_routing", true),
            (native, "verify_browser_title_drag", true),
            (native, "verify_browser_address_drag", true),
            (native, "verify_browser_tab_close", true),
            (native, "verify_browser_panel_dev", false),
            (native, "verify_dock", true),
            (native, "verify_files", true),
            (native, "verify_file_search_groups", false),
            (native, "verify_markdown_preview", true),
            (native, "verify_pdf", true),
            (native, "bonjour", false),
            (native_testing, "bonjour", true),
            (native_testing, "verify_workspace", false),
            (native, "unregistered_helper", false),
            (mounted, spinner, true),
            (mounted, steady_shimmer, true),
            (mounted, active_shimmer, true),
            (mounted, "unregistered_fixture", false),
            (capture, no_screenshot_shelf, true),
            (mounted, no_screenshot_shelf, false),
            (panel_recovery, browser_retry, true),
            (mounted, browser_retry, false),
            ("other_mounted.rs", spinner, false),
            ("other.rs", "verify_workspace", false),
            ("other.rs", "verify_browser_library", false),
            ("other.rs", "verify_browser_wheel_routing", false),
            ("other.rs", "verify_browser_title_drag", false),
            ("other.rs", "verify_browser_address_drag", false),
            ("other.rs", "verify_browser_tab_close", false),
            ("other.rs", "verify_files", false),
            ("other.rs", "verify_markdown_preview", false),
            (installed, interrupt, true),
            ("other_installed.rs", interrupt, false),
            (pi, pi_session, true),
            (pi, pi_attachment, false),
            (attachments, pi_session, false),
            (attachments, pi_attachment, true),
            (pi, pi_edit, false),
            (edits, pi_attachment, false),
            (edits, pi_edit, true),
            (edits, pi_reload, false),
            (reload, pi_edit, false),
            (reload, pi_reload, true),
            (reload, pi_retry, false),
            (retry, pi_reload, false),
            (retry, pi_retry, true),
        ]
        .map(|(path, name, expected)| (json!({"path": path, "test": name}), expected));
        let mut declarations = HashMap::new();
        for (reference, expected) in &references {
            assert_eq!(
                test_reference(run.root(), reference, false, &mut declarations).is_ok(),
                *expected,
                "{reference}"
            );
        }
        for (path, test) in additional_native_tests {
            let wrong_path = additional_native_tests
                .iter()
                .find_map(|&(candidate, _)| (candidate != path).then_some(candidate))
                .expect("at least two different paths are covered by this test");
            let reference = json!({"path": path, "test": test});
            let wrong_reference = json!({"path": wrong_path, "test": test});
            let mut native_declarations = HashMap::new();
            assert!(
                test_reference(run.root(), &reference, false, &mut native_declarations).is_ok()
            );
            assert!(
                test_reference(
                    run.root(),
                    &wrong_reference,
                    false,
                    &mut native_declarations
                )
                .is_err()
            );
        }
        for (path, test) in additional_installed_tests {
            let wrong_file = if path == additional_installed_tests[0].0 {
                additional_installed_tests[1].0
            } else {
                additional_installed_tests[0].0
            };
            let reference = json!({"path": path, "test": test});
            let wrong_reference = json!({"path": wrong_file, "test": test});
            let mut installed_declarations = HashMap::new();
            assert!(
                test_reference(run.root(), &reference, false, &mut installed_declarations).is_ok()
            );
            assert!(
                test_reference(
                    run.root(),
                    &wrong_reference,
                    false,
                    &mut installed_declarations
                )
                .is_err()
            );
        }
        let gap = json!({
            "path": native,
            "test": "verify_file_search_groups",
            "gap": "workspace-search-file-groups"
        });
        assert!(test_reference(run.root(), &gap, true, &mut declarations).is_ok());
        let spoof = json!({
            "path": "other.rs",
            "test": "verify_file_search_groups",
            "gap": "workspace-search-file-groups"
        });
        assert!(test_reference(run.root(), &spoof, true, &mut declarations).is_err());
    }

    fn fixture() -> (TestRun, Manifest) {
        let run = TestRun::new().unwrap();
        let icon = include_bytes!("../../assets/icons/lucide/arrow-down.svg");
        let license = include_bytes!("../../assets/licenses/lucide-1.43.0.txt");
        fs::write(run.root().join("icon.svg"), icon).unwrap();
        fs::write(run.root().join("LICENSE"), license).unwrap();
        let manifest = Manifest {
            schema: 2,
            assets: vec![Asset {
                path: "icon.svg".into(),
                sha256: cate_foundation::sha256_hex(icon),
                source: "https://raw.githubusercontent.com/lucide-icons/lucide/1.43.0/icons/arrow-down.svg".into(),
                license: "ISC AND MIT".into(),
                license_file: "LICENSE".into(),
                license_sha256: cate_foundation::sha256_hex(license),
            }],
            pending: vec!["application icons".into()],
        };
        (run, manifest)
    }

    #[test]
    fn pinned_partial_inventory_cannot_pass_release_gate() {
        let (run, mut manifest) = fixture();
        check_manifest(run.root(), &manifest, false).unwrap();
        let error = check_manifest(run.root(), &manifest, true).unwrap_err();
        assert!(error.to_string().contains("release assets are incomplete"));
        manifest.pending.clear();
        check_manifest(run.root(), &manifest, true).unwrap();
    }

    #[test]
    fn changed_asset_is_rejected() {
        let (run, manifest) = fixture();
        fs::write(run.root().join("icon.svg"), b"changed").unwrap();
        let error = check_manifest(run.root(), &manifest, false).unwrap_err();
        assert!(error.to_string().contains("asset digest mismatch"));
    }

    #[test]
    fn changed_license_is_rejected() {
        let (run, manifest) = fixture();
        fs::write(run.root().join("LICENSE"), b"changed").unwrap();
        let error = check_manifest(run.root(), &manifest, false).unwrap_err();
        assert!(error.to_string().contains("asset license digest mismatch"));
    }

    #[cfg(unix)]
    #[test]
    fn asset_and_license_symlinks_cannot_escape_checkout() {
        use std::os::unix::fs::symlink;
        let outside = TestRun::new().unwrap();
        for name in ["icon.svg", "LICENSE"] {
            let (run, manifest) = fixture();
            let path = run.root().join(name);
            let destination = outside.root().join(name);
            fs::rename(&path, &destination).unwrap();
            symlink(&destination, &path).unwrap();
            let error = check_manifest(run.root(), &manifest, false).unwrap_err();
            assert!(error.to_string().contains("asset escapes checkout"));
        }
    }
}
