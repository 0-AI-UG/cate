//! The panels and checkouts of an open workspace on the phone, and what the
//! person does with them.
#![cfg(unix)]

mod common;

use cate_protocol::repository_rpc::{CreateWorktree, CreateWorktreeRequest};
use common::{Computer, Desk, Phone, Service, paired};
use serde_json::{Value, json};
use std::{path::Path, process::Command};

/// Stays at work until it is stopped.
const AGENT: &str = r#"
report <<'JSON'
{"type":"session.created","sessionID":"ses_phone"}
JSON
while :; do /bin/sleep 1; done
"#;

/// Makes `folder` a repository on `trunk` and gives its commit.
fn repository(folder: &Path) -> String {
    let git = |args: &[&str]| {
        let output = Command::new("/usr/bin/git")
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(folder)
            .args(["-c", "user.name=test", "-c", "user.email=test@example.test"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q", "-b", "trunk"]);
    git(&["commit", "-q", "--allow-empty", "-m", "start"]);
    git(&["rev-parse", "HEAD"])
}

fn workspace(phone: &Phone) -> &Value {
    phone.state["workspaces"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["name"] == "app"))
        .unwrap_or(&Value::Null)
}

fn panels(phone: &Phone) -> &[Value] {
    workspace(phone)["panels"]
        .as_array()
        .map_or(&[], Vec::as_slice)
}

fn panel<'a>(phone: &'a Phone, id: &str) -> &'a Value {
    let found = panels(phone).iter().find(|panel| panel["id"] == id);
    found.unwrap_or(&Value::Null)
}

#[test]
fn the_person_makes_moves_and_closes_panels_and_is_asked_before_work_is_lost() {
    let service = Service::start();
    let mut computer = Computer::with_agent(&service, AGENT);
    let added = computer.add("app");
    let head = repository(&computer.root().join("app"));
    let mut phone = paired(&computer);
    phone.until("the workspace", |phone| !workspace(phone).is_null());
    let id = workspace(&phone)["id"].as_str().unwrap().to_owned();
    phone
        .call("workspaces.open", json!({ "workspaceId": id }))
        .unwrap();
    phone.until("the question of trust", |phone| {
        !phone.state["trustPrompt"].is_null()
    });
    phone
        .call("workspaces.answerTrust", json!({ "trusted": true }))
        .unwrap();
    phone.until("its panels", |phone| workspace(phone)["panels"].is_array());
    let mut desk = Desk::join(computer.socket(), &added);

    let choices = phone.call("panel.creatable", json!({})).unwrap();
    assert_eq!(
        choices[0],
        json!({ "type": "editor", "label": "Files", "icon": "folders", "canvas": true })
    );
    let create = |phone: &mut Phone, kind: &str, placement: Value| {
        let params = json!({ "workspaceId": id, "type": kind, "placement": placement });
        let made = phone.call("panel.create", params).unwrap();
        let made = made.as_str().expect("a panel was made").to_owned();
        phone.until("the panel", |phone| !panel(phone, &made).is_null());
        made
    };
    let nothing = json!({ "workspaceId": id, "type": "nothing" });
    assert_eq!(phone.call("panel.create", nothing), Ok(Value::Null));

    let canvas = create(&mut phone, "canvas", Value::Null);
    let on_canvas = json!({ "canvasPanelId": canvas, "point": { "x": 0.0, "y": 0.0 } });
    let first = create(&mut phone, "terminal", on_canvas.clone());
    let second = create(&mut phone, "terminal", on_canvas);
    assert_eq!(panel(&phone, &first)["title"], "Terminal 1");
    assert_eq!(panel(&phone, &second)["title"], "Terminal 2");
    assert_eq!(
        panel(&phone, &first)["onCanvas"],
        panel(&phone, &second)["onCanvas"]
    );
    assert!(panel(&phone, &first)["onCanvas"].is_string());
    assert_eq!(panel(&phone, &first)["typeLabel"], "Terminal");
    assert_eq!(panel(&phone, &first)["switchesWorktree"], true);
    assert_eq!(panel(&phone, &first)["worktreeId"], Value::Null);
    assert_eq!(workspace(&phone)["worktrees"], json!([]));

    // A surface becomes what the person picks, and only what may be there.
    let at = json!({ "canvasPanelId": canvas });
    let surface = create(&mut phone, "surface", at);
    let one = json!({ "workspaceId": id, "panelId": surface });
    let offered = phone.call("surface.choices", one).unwrap();
    let offered: Vec<_> = offered.as_array().unwrap().iter().collect();
    assert!(offered.iter().all(|choice| choice["canvas"] == true));
    let pick = |phone: &mut Phone, kind: &str| {
        let params = json!({ "workspaceId": id, "panelId": surface, "type": kind });
        phone.call("surface.pick", params).unwrap()
    };
    assert_eq!(pick(&mut phone, "canvas"), false);
    assert_eq!(pick(&mut phone, "editor"), true);
    phone.until("the pick", |phone| {
        panel(phone, &surface)["type"] == "editor"
    });

    // The primary checkout is listed once there is a second one.
    desk.call::<CreateWorktree>(&CreateWorktreeRequest {
        name: "feature".into(),
        commit: head,
    });
    // Named after its branch, having no label.
    phone.until("the checkouts", |phone| {
        let listed = &workspace(phone)["worktrees"];
        listed[0]["label"] == "trunk" && listed[1]["label"] == "feature"
    });
    let worktrees = workspace(&phone)["worktrees"].clone();
    assert_eq!(worktrees[0]["isPrimary"], true);
    assert_eq!(worktrees[1]["isPrimary"], false);
    let feature = worktrees[1]["id"].clone();
    assert!(worktrees[1]["color"].as_str().unwrap().starts_with('#'));
    let primary = worktrees[0]["id"].clone();
    assert_eq!(panel(&phone, &first)["worktreeId"], primary);

    let move_to = |phone: &mut Phone, panel: &str, worktree: &Value| {
        let params = json!({ "workspaceId": id, "panelId": panel, "worktreeId": worktree });
        phone.call("panel.setWorktree", params).unwrap()
    };
    assert_eq!(move_to(&mut phone, &first, &feature), json!({ "ok": true }));
    phone.until("the move", |phone| {
        panel(phone, &first)["worktreeId"] == feature
    });
    assert_eq!(move_to(&mut phone, &first, &primary), json!({ "ok": true }));
    phone.until("the move back", |phone| {
        panel(phone, &first)["worktreeId"] == primary
    });
    assert_eq!(phone.questions, Vec::<Value>::new());

    // An idle shell closes without a question.
    let remove = |phone: &mut Phone, panel: &str| {
        let params = json!({ "workspaceId": id, "panelId": panel });
        phone.call("panel.remove", params).unwrap()
    };
    assert_eq!(remove(&mut phone, &second), true);
    phone.until("it is gone", |phone| panel(phone, &second).is_null());
    assert_eq!(phone.questions, Vec::<Value>::new());

    // A working agent keeps its terminal unless the person says so.
    desk.launch_agent(&cate_model::PanelId::new(&*first).unwrap());
    phone.until("a working agent", |phone| {
        workspace(phone)["agents"][0].is_object()
    });
    assert_eq!(remove(&mut phone, &first), false);
    let asked = phone.questions.pop().unwrap();
    assert_eq!(asked["title"], "Close terminal?");
    assert_eq!(asked["confirmLabel"], "Close");
    assert!(
        asked["message"].as_str().unwrap().contains("Terminal 1"),
        "{asked}"
    );

    // A canvas takes its panels, and names what is open on it.
    assert_eq!(remove(&mut phone, &canvas), false);
    let asked = phone.questions.pop().unwrap();
    assert_eq!(asked["title"], "Close this canvas and its 2 panels?");
    assert_eq!(
        asked["message"],
        "Open work: 1 running program. Closing will lose it."
    );
    assert!(!panel(&phone, &first).is_null());
    phone.confirms = true;
    assert_eq!(remove(&mut phone, &canvas), true);
    phone.until("all of them gone", |phone| panels(phone).is_empty());
}

#[test]
fn the_person_places_notes_and_areas_on_the_map_and_connects_them() {
    let service = Service::start();
    let mut computer = Computer::start(&service, "127.0.0.1");
    computer.add("app");
    let mut phone = paired(&computer);
    phone.until("the workspace", |phone| !workspace(phone).is_null());
    let id = workspace(&phone)["id"].as_str().unwrap().to_owned();
    phone
        .call("workspaces.open", json!({ "workspaceId": id }))
        .unwrap();
    phone.until("the question of trust", |phone| {
        !phone.state["trustPrompt"].is_null()
    });
    phone
        .call("workspaces.answerTrust", json!({ "trusted": true }))
        .unwrap();
    phone.until("its panels", |phone| workspace(phone)["panels"].is_array());

    let call = |phone: &mut Phone, method: &str, mut params: Value| {
        params["workspaceId"] = id.as_str().into();
        phone.call(method, params).unwrap()
    };
    let canvas = call(&mut phone, "panel.create", json!({ "type": "canvas" }));
    let canvas = canvas.as_str().unwrap().to_owned();
    phone.until("the canvas", |phone| {
        panel(phone, &canvas)["canvas"].is_object()
    });
    let canvas_id = panel(&phone, &canvas)["canvas"]["id"].clone();
    let shown = |phone: &Phone| panel(phone, &canvas)["canvas"].clone();

    // On an empty canvas there is nothing to choose between.
    let visible = json!({ "x": 0.0, "y": 0.0, "width": 1200.0, "height": 800.0 });
    let planned = json!({
        "canvasPanelId": canvas, "subject": { "kind": "note" }, "visible": visible,
    });
    let plan = call(&mut phone, "canvas.plan", planned);
    let spot = plan["place"].clone();
    assert_eq!(spot["rect"]["width"], 240.0);
    let placement = json!({ "canvasPanelId": canvas, "spot": spot });
    let note = json!({ "placement": placement, "text": "Use the new API" });
    let note = call(&mut phone, "canvas.addNote", note);
    phone.until("the note", |phone| shown(phone)["notes"][0]["id"] == note);
    assert_eq!(shown(&phone)["notes"][0]["author"], "Test phone");

    let terminal = json!({
        "canvasPanelId": canvas,
        "subject": { "kind": "panel", "type": "terminal" },
        "visible": visible,
    });
    let plan = call(&mut phone, "canvas.plan", terminal);
    let spot = plan.get("place").unwrap_or(&plan["pick"][0]).clone();
    let placement = json!({ "canvasPanelId": canvas, "spot": spot });
    let made = json!({ "type": "terminal", "placement": placement });
    let agent = call(&mut phone, "panel.create", made);
    let agent = agent.as_str().unwrap().to_owned();
    phone.until("the terminal", |phone| !panel(phone, &agent).is_null());
    assert_eq!(shown(&phone)["notes"][0]["sendTo"], json!([agent]));
    assert_eq!(panel(&phone, &agent)["relatable"], true);
    assert_eq!(panel(&phone, &agent)["execution"], true);
    let node = shown(&phone)["nodes"][0]["id"].clone();

    let a = json!({ "kind": "panel", "id": agent });
    let b = json!({ "kind": "note", "id": note });
    let ends = json!({ "a": a, "b": b });
    assert_eq!(call(&mut phone, "relations.connect", ends), true);
    phone.until("the connection", |phone| {
        panel(phone, &agent)["connected"][0]["title"] == "Use the new API"
    });
    let relation = workspace(&phone)["relations"][0].clone();
    assert_eq!(relation["curve"]["fromId"], note);
    assert_eq!(relation["curve"]["toId"], node);
    assert_eq!(relation["curve"]["canvasId"], canvas_id);
    assert_eq!(relation["curve"]["arrow"].as_array().unwrap().len(), 3);
    let mode = json!({ "panelId": agent, "mode": "off" });
    assert_eq!(call(&mut phone, "relations.setContextMode", mode), true);
    phone.until("context off", |phone| {
        panel(phone, &agent)["contextModeLabel"] == "Off"
    });
    let gone = json!({ "relationId": relation["id"] });
    assert_eq!(call(&mut phone, "relations.remove", gone), true);
    phone.until("no connection", |phone| {
        workspace(phone)["relations"] == json!([])
    });

    // A skill a person put into the workspace by hand is listed, goes to the
    // agent once and onto the map.
    let skill = computer.root().join("app/.cate/skills/pdf");
    std::fs::create_dir_all(&skill).unwrap();
    let text = "---\nname: PDF\ndescription: About PDF\n---\n";
    std::fs::write(skill.join("SKILL.md"), text).unwrap();
    let listed = call(&mut phone, "skills.list", json!({ "panelId": agent }));
    let pdf = json!({ "name": "pdf", "title": "PDF", "description": "About PDF", "given": false });
    assert_eq!(listed, json!({ "trusted": true, "skills": [pdf] }));
    let give = json!({ "panelId": agent, "name": "pdf" });
    assert_eq!(call(&mut phone, "agents.addSkill", give.clone()), true);
    phone.until("the given skill", |phone| {
        panel(phone, &agent)["connected"][0]["title"] == "pdf"
    });
    assert_eq!(call(&mut phone, "agents.addSkill", give), true);
    let none = json!({ "panelId": agent, "name": "nothing" });
    assert_eq!(call(&mut phone, "agents.addSkill", none), false);
    let listed = call(&mut phone, "skills.list", json!({ "panelId": agent }));
    assert_eq!(listed["skills"][0]["given"], true);
    let onto =
        json!({ "canvasId": canvas_id, "name": "pdf", "center": { "x": 5000.0, "y": 5000.0 } });
    assert_eq!(call(&mut phone, "canvas.addSkill", onto), true);
    phone.until("both skills", |phone| {
        shown(phone)["skills"].as_array().unwrap().len() == 2
    });

    let free = json!({
        "canvasPanelId": canvas,
        "subject": { "kind": "area" },
        "point": { "x": 3000.0, "y": 3000.0 },
    });
    let spot = call(&mut phone, "canvas.freeSpot", free);
    let placement = json!({ "canvasPanelId": canvas, "spot": spot });
    let area = call(
        &mut phone,
        "canvas.addArea",
        json!({ "placement": placement }),
    );
    phone.until("the area", |phone| shown(phone)["areas"][0]["id"] == area);
    let rect = json!({ "x": 2000.0, "y": 2000.0, "width": 900.0, "height": 700.0 });
    let edit = json!({ "canvasId": canvas_id, "areaId": area, "title": "API", "rect": rect });
    assert_eq!(call(&mut phone, "canvas.updateArea", edit), true);
    phone.until("the edit", |phone| {
        let area = &shown(phone)["areas"][0];
        area["title"] == "API" && area["rect"] == rect
    });
    let moved = json!({
        "canvasId": canvas_id, "areaId": area, "origin": { "x": 2400.0, "y": 2000.0 },
    });
    assert_eq!(call(&mut phone, "canvas.moveArea", moved), true);
    phone.until("the move", |phone| {
        shown(phone)["areas"][0]["rect"]["x"] == 2400.0
    });
    let removed = json!({ "canvasId": canvas_id, "areaId": area, "contents": true });
    assert_eq!(call(&mut phone, "canvas.removeArea", removed), true);
    let removed = json!({ "canvasId": canvas_id, "noteId": note });
    assert_eq!(call(&mut phone, "canvas.removeNote", removed), true);
    phone.until("an empty map", |phone| {
        let map = shown(phone);
        map["areas"] == json!([]) && map["notes"] == json!([])
    });
}
