use crate::{Result, cargo, host, json_file, output, root};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

#[derive(Deserialize)]
struct Policy {
    allowed_dependencies: HashMap<String, Vec<String>>,
    forbidden_production_packages: Vec<String>,
    forbidden_packages: Vec<String>,
    forbidden_features: HashMap<String, Vec<String>>,
    ui_packages: Vec<String>,
    headless_roots: Vec<String>,
    shipping_roots: Vec<String>,
    pure_roots: Vec<String>,
    pure_external_packages: Vec<String>,
    pure_text_search_packages: Vec<String>,
    ordered_json_packages: Vec<String>,
    forbidden_links: HashMap<String, Vec<String>>,
    application_roots: Vec<String>,
    service_only_packages: Vec<String>,
}
#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_members: Vec<String>,
    resolve: Resolve,
}
#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
}
#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}
#[derive(Deserialize)]
struct Node {
    id: String,
    deps: Vec<Dependency>,
    features: Vec<String>,
}
#[derive(Deserialize)]
struct Dependency {
    pkg: String,
    dep_kinds: Vec<Kind>,
}
#[derive(Deserialize)]
struct Kind {
    kind: Option<String>,
}
fn production(dep: &Dependency) -> bool {
    dep.dep_kinds
        .iter()
        .any(|kind| kind.kind.as_deref() != Some("dev"))
}

fn validate(metadata: &Metadata, policy: &Policy) -> Result {
    let packages: HashMap<_, _> = metadata
        .packages
        .iter()
        .map(|p| (p.id.as_str(), p.name.as_str()))
        .collect();
    let nodes: HashMap<_, _> = metadata
        .resolve
        .nodes
        .iter()
        .map(|n| (n.id.as_str(), n))
        .collect();
    let members: HashSet<_> = metadata
        .workspace_members
        .iter()
        .map(String::as_str)
        .collect();
    for id in &members {
        let name = packages[id];
        let allow = policy
            .allowed_dependencies
            .get(name)
            .ok_or_else(|| format!("workspace crate {name} has no dependency policy"))?;
        for dep in nodes[id]
            .deps
            .iter()
            .filter(|dep| production(dep) && members.contains(dep.pkg.as_str()))
        {
            let dependency = packages[dep.pkg.as_str()];
            if !allow.iter().any(|name| name == dependency) {
                return Err(
                    format!("forbidden production dependency: {name} -> {dependency}").into(),
                );
            }
        }
    }
    for shipping in policy
        .shipping_roots
        .iter()
        .chain(&policy.pure_roots)
        .chain(policy.forbidden_links.keys())
    {
        let start = metadata
            .packages
            .iter()
            .find(|p| &p.name == shipping)
            .ok_or_else(|| format!("missing shipping crate {shipping}"))?;
        let mut pending = vec![(start.id.as_str(), false, false)];
        let mut seen = HashSet::new();
        while let Some((id, ordered_json, text_search)) = pending.pop() {
            if !seen.insert((id, ordered_json, text_search)) {
                continue;
            }
            let name = packages[id];
            let node = nodes[id];
            let permitted_pure = policy.pure_external_packages.iter().any(|p| p == name)
                || (ordered_json && policy.ordered_json_packages.iter().any(|p| p == name))
                || (text_search && policy.pure_text_search_packages.iter().any(|p| p == name));
            if policy.pure_roots.contains(shipping) && !members.contains(id) && !permitted_pure {
                return Err(
                    format!("pure crate {shipping} links unapproved package {name}").into(),
                );
            }
            if policy
                .forbidden_links
                .get(shipping)
                .is_some_and(|banned| banned.iter().any(|p| p == name))
            {
                return Err(format!(
                    "{shipping} transitively links isolated implementation {name}"
                )
                .into());
            }

            if policy
                .forbidden_production_packages
                .iter()
                .any(|n| n == name)
                || policy.forbidden_packages.iter().any(|n| n == name)
            {
                return Err(
                    format!("{shipping} transitively links forbidden package {name}").into(),
                );
            }
            if policy.headless_roots.contains(shipping)
                && policy.ui_packages.iter().any(|n| n == name)
            {
                return Err(format!("headless crate {shipping} transitively links {name}").into());
            }
            if let Some(banned) = policy.forbidden_features.get(name) {
                for feature in &node.features {
                    if banned.contains(feature) {
                        return Err(format!("forbidden feature: {name}/{feature}").into());
                    }
                }
            }
            if node.features.iter().any(|f| f == "e2e") {
                return Err(
                    format!("shipping crate {shipping} enables test feature in {name}").into(),
                );
            }
            let ordered_json = ordered_json
                || (name == "serde_json" && node.features.iter().any(|f| f == "preserve_order"));
            pending.extend(node.deps.iter().filter(|dep| production(dep)).map(|dep| {
                let target = dep.pkg.as_str();
                let text_search =
                    text_search || (name == "cate-model" && packages[target] == "regex");
                (target, ordered_json, text_search)
            }));
        }
    }
    Ok(())
}

/// `cargo metadata` unites the features of all members, so it cannot show what
/// one application links. `tree` lists the packages of that application alone.
fn validate_application(application: &str, tree: &str, policy: &Policy) -> Result {
    let packages: Vec<_> = tree
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .collect();
    if !packages.contains(&application) {
        return Err(format!("no resolved packages for {application}").into());
    }
    match policy
        .service_only_packages
        .iter()
        .find(|banned| packages.contains(&banned.as_str()))
    {
        Some(banned) => {
            Err(format!("{application} alone links the service package {banned}").into())
        }
        None => Ok(()),
    }
}

pub fn check(target: Option<&str>) -> Result {
    let policy: Policy = serde_json::from_value(json_file("config/architecture.json")?)?;
    let target = target.map(str::to_owned).map(Ok).unwrap_or_else(host)?;
    let mut command = cargo();
    command.args([
        "metadata",
        "--locked",
        "--format-version",
        "1",
        "--filter-platform",
        &target,
    ]);
    if crate::building::native_desktop_target(&target) {
        command.args(["--features", crate::building::NATIVE_UI]);
    }
    let text = output(&mut command)?;
    let metadata = serde_json::from_str(&text)?;
    validate(&metadata, &policy)?;
    for application in &policy.application_roots {
        let mut command = cargo();
        command.args([
            "tree",
            "--locked",
            "--package",
            application,
            "--edges",
            "normal,build",
            "--prefix",
            "none",
            "--target",
            &target,
        ]);
        if application == "cate-desktop" && crate::building::native_desktop_target(&target) {
            command.args(["--features", crate::building::NATIVE_UI]);
        }
        validate_application(application, &output(&mut command)?, &policy)?;
    }
    let desktop = std::fs::read_to_string(root().join("crates/cate-desktop/Cargo.toml"))?;
    // Both native test targets must remain opt-in; graph validation checks production resolution.
    if desktop.matches("required-features = [\"e2e\"]").count() != 2 {
        return Err("desktop test binary and integration target must both require e2e".into());
    }
    println!("Resolved architecture and shipping features passed for {target}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn policy() -> Policy {
        serde_json::from_value(json_file("config/architecture.json").expect("policy"))
            .expect("valid policy")
    }
    fn graph(through: &str, kind: Option<&str>) -> Metadata {
        serde_json::from_value(serde_json::json!({
            "packages": [{"id":"desktop","name":"cate-desktop"},{"id":"middle","name":"cate-client"},{"id":"bad","name":through}],
            "workspace_members":["desktop","middle"],
            "resolve":{"nodes":[
                {"id":"desktop","features":[],"deps":[{"pkg":"middle","dep_kinds":[{"kind":null}]}]},
                {"id":"middle","features":[],"deps":[{"pkg":"bad","dep_kinds":[{"kind":kind}]}]},
                {"id":"bad","features":[],"deps":[]}
            ]}
        })).expect("graph")
    }
    #[test]
    fn catches_forbidden_transitive_normal_and_build_dependencies() {
        let mut policy = policy();
        policy.shipping_roots = vec!["cate-desktop".into()];
        policy.pure_roots.clear();
        policy
            .forbidden_links
            .retain(|name, _| name == "cate-desktop");
        for kind in [None, Some("build")] {
            assert!(validate(&graph("cate-test-support", kind), &policy).is_err());
        }
        assert!(validate(&graph("cate-test-support", Some("dev")), &policy).is_ok());
    }
    #[test]
    fn rejects_an_engine_link_from_the_client() {
        let mut policy = policy();
        policy.shipping_roots = vec!["cate-desktop".into()];
        policy.pure_roots.clear();
        policy
            .forbidden_links
            .retain(|name, _| name == "cate-desktop");
        let mut metadata = graph("cate-engine", None);
        metadata.workspace_members.push("bad".into());
        assert!(validate(&metadata, &policy).is_err());
    }
    #[test]
    fn rejects_ui_dependencies_and_test_features_in_shipping_graphs() {
        let mut policy = policy();
        policy.shipping_roots = vec!["cate-client".into()];
        policy.pure_roots.clear();
        policy.forbidden_links.clear();
        assert!(validate(&graph("gpui", None), &policy).is_err());
        let mut metadata = graph("serde", None);
        metadata.resolve.nodes[1].features.push("e2e".into());
        assert!(validate(&metadata, &policy).is_err());
    }

    fn single_root(root: &str, dependency: &str, kind: Option<&str>) -> Metadata {
        serde_json::from_value(serde_json::json!({
            "packages":[{"id":"root","name":root},{"id":"dependency","name":dependency}],
            "workspace_members":["root"],
            "resolve":{"nodes":[
                {"id":"root","features":[],"deps":[{"pkg":"dependency","dep_kinds":[{"kind":kind}]}]},
                {"id":"dependency","features":[],"deps":[]}
            ]}
        })).expect("single root graph")
    }

    #[test]
    fn engine_rejects_client_dependencies_and_cli_rejects_engine_dependencies() {
        let mut policy = policy();
        policy.shipping_roots.clear();
        policy.pure_roots.clear();
        policy.forbidden_links.clear();

        for (root, dependency) in [("cate-engine", "cate-client"), ("cate-cli", "cate-engine")] {
            let mut metadata = single_root(root, dependency, None);
            metadata.workspace_members.push("dependency".into());
            let error = validate(&metadata, &policy).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("forbidden production dependency: {root} -> {dependency}")
            );
            metadata.packages[1].name = "cate-protocol".into();
            assert!(validate(&metadata, &policy).is_ok());
        }
    }

    #[test]
    fn applications_resolved_alone_stay_free_of_service_packages() {
        let policy = policy();
        let tree = "cate-engine v2.1.0 (/x)\nhyper v1.12.0\n";
        assert!(validate_application("cate-engine", tree, &policy).is_ok());
        for package in ["h2 v0.4.20", "cate-connect v2.1.0 (/x)"] {
            let error = validate_application("cate-engine", &format!("{tree}{package}\n"), &policy)
                .unwrap_err();
            assert!(error.to_string().contains("service package"), "{error}");
        }
        assert!(validate_application("cate-engine", "", &policy).is_err());
    }

    #[test]
    fn renamed_gpui_packages_cannot_enter_headless_or_browser_graphs() {
        let original = policy();
        for root in [
            "cate-engine",
            "cate-cli",
            "cate-client",
            "cate-mobile",
            "cate-browser",
        ] {
            for package in original
                .ui_packages
                .iter()
                .filter(|name| name.starts_with("gpui"))
            {
                let mut scoped = policy();
                scoped.shipping_roots = vec![root.into()];
                scoped.pure_roots.clear();
                scoped.forbidden_links.retain(|name, _| name == root);
                for kind in [None, Some("build")] {
                    let error = validate(&single_root(root, package, kind), &scoped)
                        .expect_err("UI boundary");
                    assert!(error.to_string().contains(package), "{error}");
                }
                assert!(validate(&single_root(root, package, Some("dev")), &scoped).is_ok());
            }
        }
    }
    #[test]
    fn desktop_ui_allowance_does_not_admit_test_hooks_or_script_shells() {
        let mut scoped = policy();
        scoped.shipping_roots = vec!["cate-desktop".into()];
        scoped.pure_roots.clear();
        scoped
            .forbidden_links
            .retain(|name, _| name == "cate-desktop");
        for package in scoped
            .ui_packages
            .iter()
            .filter(|name| name.starts_with("gpui"))
        {
            let mut metadata = single_root("cate-desktop", package, None);
            assert!(validate(&metadata, &scoped).is_ok(), "{package}");
            metadata.resolve.nodes[1]
                .features
                .push("test-support".into());
            assert!(
                validate(&metadata, &scoped).is_err(),
                "{package} test hooks"
            );
        }
        for package in [
            "gpui-shell",
            "gpui-webview",
            "wry",
            "lb-wry",
            "quickjs-jit",
            "quickjs-jit-runtime",
            "quickjs-jit-sys",
            "quickjs-jit-core",
            "quickjs-jit-stdlib",
        ] {
            for kind in [None, Some("build")] {
                assert!(
                    validate(&single_root("cate-desktop", package, kind), &scoped).is_err(),
                    "{package}"
                );
            }
        }
        let mut metadata = single_root("cate-desktop", "gpui-kit", None);
        metadata.resolve.nodes[1]
            .features
            .push("tree-sitter".into());
        assert!(validate(&metadata, &scoped).is_err());
    }

    #[test]
    fn pure_contracts_cannot_acquire_an_io_dependency() {
        let mut policy = policy();
        policy.shipping_roots.clear();
        policy.forbidden_links.clear();
        for owner in ["cate-model", "cate-protocol"] {
            policy.pure_roots = vec![owner.into()];
            for package in ["rustix", "tokio"] {
                let mut metadata = graph(package, None);
                metadata.packages[1].name = owner.into();
                let error = validate(&metadata, &policy).unwrap_err();
                assert_eq!(
                    error.to_string(),
                    format!("pure crate {owner} links unapproved package {package}")
                );
                metadata.packages[2].name = "serde".into();
                assert!(validate(&metadata, &policy).is_ok());
            }
        }
    }

    #[test]
    fn pure_text_search_dependencies_stay_on_the_model_matcher_branch() {
        let mut policy = policy();
        policy.shipping_roots.clear();
        policy.pure_roots = vec!["cate-model".into(), "cate-protocol".into()];
        policy.forbidden_links.clear();
        let mut metadata: Metadata = serde_json::from_value(serde_json::json!({
            "packages": [
                {"id":"model","name":"cate-model"},
                {"id":"protocol","name":"cate-protocol"},
                {"id":"matcher","name":"regex"},
                {"id":"syntax","name":"regex-syntax"}
            ],
            "workspace_members":["model","protocol"],
            "resolve":{"nodes":[
                {"id":"model","features":[],"deps":[{"pkg":"matcher","dep_kinds":[{"kind":null}]}]},
                {"id":"protocol","features":[],"deps":[{"pkg":"model","dep_kinds":[{"kind":null}]}]},
                {"id":"matcher","features":[],"deps":[{"pkg":"syntax","dep_kinds":[{"kind":null}]}]},
                {"id":"syntax","features":[],"deps":[]}
            ]}
        }))
        .unwrap();
        assert!(validate(&metadata, &policy).is_ok());
        metadata.resolve.nodes[1].deps.push(Dependency {
            pkg: "matcher".into(),
            dep_kinds: vec![Kind { kind: None }],
        });
        assert!(validate(&metadata, &policy).is_err());
        metadata.resolve.nodes[1].deps.pop();
        metadata.packages[3].name = "tokio".into();
        assert!(validate(&metadata, &policy).is_err());
    }

    #[test]
    fn ordered_map_dependencies_are_confined_to_serde_json() {
        let mut policy = policy();
        policy.shipping_roots.clear();
        policy.pure_roots = vec!["cate-model".into()];
        policy.forbidden_links.clear();
        let mut metadata: Metadata = serde_json::from_value(serde_json::json!({
            "packages": [
                {"id":"model","name":"cate-model"},
                {"id":"json","name":"serde_json"},
                {"id":"map","name":"indexmap"}
            ],
            "workspace_members":["model"],
            "resolve":{"nodes":[
                {"id":"model","features":[],"deps":[{"pkg":"json","dep_kinds":[{"kind":null}]}]},
                {"id":"json","features":[],"deps":[{"pkg":"map","dep_kinds":[{"kind":null}]}]},
                {"id":"map","features":[],"deps":[]}
            ]}
        }))
        .unwrap();
        assert!(validate(&metadata, &policy).is_err());
        metadata.resolve.nodes[1]
            .features
            .push("preserve_order".into());
        assert!(validate(&metadata, &policy).is_ok());
        metadata.resolve.nodes[0].deps.push(Dependency {
            pkg: "map".into(),
            dep_kinds: vec![Kind { kind: None }],
        });
        assert!(validate(&metadata, &policy).is_err());
    }
}
