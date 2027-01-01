// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

mod common;

use common::{Doc, host, load, scratch};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};
use weave_core::node::{DetachedOutcome, LiveEffect, LiveFrame};
use weave_core::{NodeId, Value};
use weave_plugin::{Always, Outcome};

// The process launcher allows 30 seconds each for hello and describe.
const SERVICE_START_DEADLINE: Duration = Duration::from_secs(65);

fn manifest() -> &'static str {
    r#"
format = "weave-plugin 1.2"
[plugin]
publisher = "fixture"
id = "m5"
rpc = "m5"
version = "1.0.0"
weave = ">=0.1, <0.2"
[[component]]
id = "m5.kernels"
provider = "process"
path = "service.js"
contract = "weave-node 2.0"
mode = "service"
args = ['--literal $HOME "with spaces"']
nodes = ["M5Counter", "M5Second", "M5Stream", "M5Wait"]
"#
}

fn fixture(root: &Path) {
    let set = root.join("m5");
    std::fs::create_dir(&set).unwrap();
    std::fs::write(set.join("service.js"), include_str!("fixtures/m5-service.js")).unwrap();
    std::fs::write(set.join("weave-plugin.toml"), manifest()).unwrap();
}

fn set_dirty(doc: &mut Doc, uid: &str) {
    let id = doc.id(uid);
    doc.engine.lock().unwrap().set_dirty(id);
}

fn start_detached(doc: &mut Doc, uid: &str) -> (NodeId, Receiver<LiveFrame>) {
    let node = doc.id(uid);
    let (tx, rx) = mpsc::channel();
    let mut job = doc.engine.lock().unwrap().prepare_live(node, tx).unwrap().unwrap();
    job.run();
    let mut engine = doc.engine.lock().unwrap();
    engine.finish(job);
    assert!(engine.node(node).unwrap().is_detached());
    (node, rx)
}

fn live_ending(rx: Receiver<LiveFrame>, mut update: impl FnMut(LiveEffect)) -> (u64, DetachedOutcome) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let frame = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("detached frames before deadline");
        match frame.effect {
            LiveEffect::Complete(outcome) => return (frame.run_gen, *outcome),
            other => update(other),
        }
    }
}

#[test]
fn service_arguments_are_literal_process_arguments() {
    let (manifest, findings) = weave_plugin::manifest::parse(manifest(), weave_contracts::Policy::default());
    assert!(findings.is_empty(), "{findings:?}");
    let component = manifest.unwrap().components.remove(0);
    assert!(component.service);
    assert_eq!(component.args, [r#"--literal $HOME "with spaces""#]);
}

#[test]
fn service_rejects_non_string_args_and_args_on_non_process_components() {
    let numeric = manifest().replace("args = ['--literal $HOME \"with spaces\"']", "args = [1]");
    let (parsed, findings) = weave_plugin::manifest::parse(&numeric, weave_contracts::Policy::default());
    assert!(parsed.is_none() && findings.iter().any(|finding| finding.rule == "WL302"));
    let native = manifest().replace("provider = \"process\"", "provider = \"native\"");
    let (parsed, findings) = weave_plugin::manifest::parse(&native, weave_contracts::Policy::default());
    assert!(
        parsed.is_none()
            && findings
                .iter()
                .any(|finding| { finding.rule == "WL310" && finding.location.ends_with(".args") })
    );
}

#[test]
fn service_restarts_and_unloaded_nodes_reattach_to_the_new_process() {
    let root = scratch("m5-service");
    fixture(&root);
    let mut plugin_host = host();
    let (mut components, report) = load(&mut plugin_host, std::slice::from_ref(&root));
    assert_eq!(report.get("fixture/m5").unwrap().outcome, Outcome::Loaded, "{report:?}");
    let mut doc = Doc::new(&components.registry);
    components.attach(doc.engine.clone());
    let first = doc.add("M5Counter");
    let second = doc.add("M5Second");
    let pid = doc.request(&first, "pid");
    assert!(matches!(pid, Value::Int(_)));
    assert_eq!(doc.request(&second, "pid"), pid);
    assert_eq!(doc.request(&first, "arg"), Value::str(r#"--literal $HOME "with spaces""#));
    assert_eq!(doc.request(&second, "count"), Value::Int(1));

    let id = doc.id(&first);
    let state = Value::from_json(&serde_json::json!({"api":2,"state":"crash"}));
    doc.engine.lock().unwrap().node_mut(id).unwrap().set_kernel_state(&state);
    set_dirty(&mut doc, &first);
    doc.request(&first, "pid");
    assert!(doc.error(&first).unwrap().contains("restarting"));

    set_dirty(&mut doc, &second);
    assert_ne!(doc.request(&second, "pid"), pid);
    assert_eq!(doc.request(&second, "count"), Value::Int(2), "restart restores saved state");

    plugin_host.unload("fixture/m5");
    components.forget("fixture/m5");
    set_dirty(&mut doc, &second);
    doc.request(&second, "pid");
    let error = doc.error(&second).unwrap();
    assert!(error.contains("fixture/m5") && error.contains("load"), "{error}");

    let report = plugin_host.load(&[root], &mut components, &mut Always(true));
    assert_eq!(report.get("fixture/m5").unwrap().outcome, Outcome::Loaded, "{report:?}");
    assert_eq!(doc.request(&second, "count"), Value::Int(3), "load reattaches the existing node");
}

#[test]
fn service_rejects_a_waiting_compute_when_the_relaunch_fails() {
    let root = scratch("m5-failed-relaunch");
    fixture(&root);
    std::fs::write(
        root.join("m5/weave-plugin.toml"),
        manifest().replace("args = ['--literal $HOME \"with spaces\"']", "args = [\"--fail-relaunch\"]"),
    )
    .unwrap();
    let (ready, started) = mpsc::channel();
    let (result, completed) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let (components, report) = load(&mut host(), &[root]);
        assert_eq!(report.get("fixture/m5").unwrap().outcome, Outcome::Loaded, "{report:?}");
        ready.send(()).unwrap();
        let mut doc = Doc::new(&components.registry);
        let crash = doc.add("M5Counter");
        let waiting = doc.add("M5Second");
        let id = doc.id(&crash);
        let state = Value::from_json(&serde_json::json!({"api":2,"state":"crash"}));
        doc.engine.lock().unwrap().node_mut(id).unwrap().set_kernel_state(&state);
        doc.request(&crash, "pid");
        assert!(doc.error(&crash).unwrap().contains("restarting"));
        doc.request(&waiting, "pid");
        result.send(doc.error(&waiting).unwrap()).unwrap();
    });
    started.recv_timeout(SERVICE_START_DEADLINE).expect("initial service did not start");
    let message = completed.recv_timeout(SERVICE_START_DEADLINE).expect("waiting compute never completed");
    assert!(
        message.contains("fixture/m5") && message.contains("fixture refused to start after crash"),
        "{message}"
    );
    worker.join().unwrap();
}

#[test]
fn service_streams_ten_thousand_deltas_byte_for_byte_and_interrupts_lost_runs() {
    let root = scratch("m5-detached");
    fixture(&root);
    let mut plugin_host = host();
    let (mut components, report) = load(&mut plugin_host, &[root]);
    assert_eq!(report.get("fixture/m5").unwrap().outcome, Outcome::Loaded, "{report:?}");
    let mut doc = Doc::new(&components.registry);
    components.attach(doc.engine.clone());
    let stream = doc.add("M5Stream");
    let (node, rx) = start_detached(&mut doc, &stream);
    let mut bytes = String::new();
    let mut frames = 0;
    let (generation, done) = live_ending(rx, |effect| {
        if let LiveEffect::Stream { value: Value::Str(delta), .. } = effect {
            bytes.push_str(&delta);
            frames += 1;
        }
    });
    let want: String = (0..10000).map(|index| format!("Δ{index}\r\n")).collect();
    assert_eq!(bytes.as_bytes(), want.as_bytes());
    assert!(frames < 100, "received {frames} frames");
    assert!(matches!(&done, DetachedOutcome::Complete { pulses, .. } if pulses.len() == 1));
    let mut engine = doc.engine.lock().unwrap();
    assert!(engine.finish_detached(node, generation, done).unwrap());
    assert_eq!(engine.node(node).unwrap().cached("count"), Value::Int(10000));
    drop(engine);

    let pending = doc.add("M5Wait");
    let (node, rx) = start_detached(&mut doc, &pending);
    let crash = doc.add("M5Counter");
    let crash_id = doc.id(&crash);
    let state = Value::from_json(&serde_json::json!({"api":2,"state":"crash"}));
    doc.engine.lock().unwrap().node_mut(crash_id).unwrap().set_kernel_state(&state);
    doc.request(&crash, "pid");
    let (generation, ending) = live_ending(rx, |_| {});
    assert!(matches!(&ending, DetachedOutcome::Failed { message, .. } if message.contains("interrupted")));
    let mut engine = doc.engine.lock().unwrap();
    assert!(engine.finish_detached(node, generation, ending).unwrap());
    assert!(!engine.node(node).unwrap().is_detached());
    drop(engine);

    let (node, rx) = start_detached(&mut doc, &pending);
    assert!(doc.engine.lock().unwrap().cancel_detached(node).unwrap());
    let (_, ending) = live_ending(rx, |_| {});
    assert!(matches!(ending, DetachedOutcome::Failed { message, .. } if message.contains("received cancel")));
}

#[test]
fn service_rpc_replies_out_of_order_and_receives_cancellation() {
    let root = scratch("m5-rpc");
    fixture(&root);
    let (components, report) = load(&mut host(), &[root]);
    assert_eq!(report.get("fixture/m5").unwrap().outcome, Outcome::Loaded, "{report:?}");
    let endpoint = components.backend("m5.kernels").unwrap().service_endpoint().unwrap();
    let cancelled = Arc::new(AtomicBool::new(false));
    let other = endpoint.clone();
    let signal = cancelled.clone();
    let worker = std::thread::spawn(move || {
        other.call("m5.wait", &serde_json::Value::Null, &signal, Duration::from_secs(8))
    });
    let status = |key: &str| {
        let deadline = Instant::now() + Duration::from_secs(4);
        loop {
            let result = endpoint
                .call(
                    "m5.status",
                    &serde_json::json!({"ping": true}),
                    &AtomicBool::new(false),
                    deadline.saturating_duration_since(Instant::now()),
                )
                .unwrap();
            if result[key] == 1 {
                return result;
            }
            assert!(Instant::now() < deadline, "{key}: {result}");
        }
    };
    assert_eq!(status("waiting")["params"]["ping"], true);
    cancelled.store(true, Ordering::Release);
    assert_eq!(worker.join().unwrap().unwrap_err()["code"], -32800);
    assert_eq!(status("cancellations")["waiting"], 0);
}

#[test]
fn service_rpc_treats_a_null_error_as_success() {
    let root = scratch("m5-null-error");
    fixture(&root);
    let (components, report) = load(&mut host(), &[root]);
    assert_eq!(report.get("fixture/m5").unwrap().outcome, Outcome::Loaded, "{report:?}");
    let endpoint = components.backend("m5.kernels").unwrap().service_endpoint().unwrap();
    let result = endpoint
        .call(
            "m5.null-error",
            &serde_json::json!({"ping": 7}),
            &AtomicBool::new(false),
            Duration::from_secs(4),
        )
        .unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["params"]["ping"], 7, "{result}");
}

#[test]
fn a_second_rpc_namespace_claim_is_refused() {
    let root = scratch("m5-duplicate");
    fixture(&root);
    let duplicate = root.join("m6");
    std::fs::create_dir(&duplicate).unwrap();
    std::fs::copy(root.join("m5/service.js"), duplicate.join("service.js")).unwrap();
    let text = manifest().replace("id = \"m5\"", "id = \"m6\"").replace("m5.kernels", "m6.kernels");
    std::fs::write(duplicate.join("weave-plugin.toml"), text).unwrap();
    let (_, report) = load(&mut host(), &[root]);
    let duplicate = report.get("fixture/m6").unwrap();
    assert_eq!(duplicate.outcome, Outcome::Refused, "{report:?}");
    assert!(duplicate.findings.iter().any(|finding| finding.rule == "WL326"));
}

#[test]
fn service_components_with_the_same_short_id_keep_their_own_namespace_endpoint() {
    let root = scratch("m5-publishers");
    let text = manifest()
        .replace("nodes = [\"M5Counter\", \"M5Second\", \"M5Stream\", \"M5Wait\"]", "nodes = []")
        .replace("args = ['--literal $HOME \"with spaces\"']", "args = [\"--rpc-only\"]");
    for (publisher, namespace) in [("fixture", "m5"), ("other", "other-m5")] {
        let set = root.join(publisher);
        std::fs::create_dir(&set).unwrap();
        let manifest = text
            .replace("publisher = \"fixture\"", &format!("publisher = \"{publisher}\""))
            .replace("rpc = \"m5\"", &format!("rpc = \"{namespace}\""));
        std::fs::write(set.join("weave-plugin.toml"), manifest).unwrap();
        std::fs::write(set.join("service.js"), include_str!("fixtures/m5-service.js")).unwrap();
    }
    let (mut components, report) = load(&mut host(), &[root]);
    assert_eq!(report.loaded(), ["fixture/m5", "other/m5"], "{report:?}");
    let call = |set, method| {
        components
            .backend_for(set, "m5.kernels")
            .unwrap()
            .service_endpoint()
            .unwrap()
            .call(method, &serde_json::Value::Null, &AtomicBool::new(false), Duration::from_secs(2))
            .unwrap()
    };
    let first = call("fixture/m5", "m5.status");
    let second = call("other/m5", "other-m5.status");
    assert_ne!(first["pid"], second["pid"]);
    assert!(components.forget("fixture/m5").is_empty(), "RPC-only service has no node kinds");
    assert!(components.backend_for("fixture/m5", "m5.kernels").is_none());
    assert!(components.backend_for("other/m5", "m5.kernels").is_some());
}

#[test]
fn unknown_ui_kinds_keep_namespace_bound_fallbacks_and_majors_are_checked() {
    use weave_plugin::ui::UiFallback;

    let root = scratch("m5-ui");
    fixture(&root);
    let file = root.join("m5/weave-plugin.toml");
    let ui = format!(
        "{}\n[ui]\ncontract = \"weave-agent-ui/1\"\nsurfaces = [\"composer\", \"new_panel\", \"agent_body\"]\ncontrols = [\"new_picker\"]\n",
        manifest()
    );
    std::fs::write(&file, &ui).unwrap();
    let mut plugin_host = host();
    plugin_host.native_ui.surfaces.insert("composer".into());
    let (components, report) = load(&mut plugin_host, std::slice::from_ref(&root));
    let line = report.get("fixture/m5").unwrap();
    assert_eq!(line.outcome, Outcome::Loaded, "{report:?}");
    for kind in ["new_panel", "agent_body", "new_picker"] {
        assert!(
            line.findings.iter().any(|finding| finding.rule == "WL328" && finding.message.contains(kind))
        );
    }
    let binding = plugin_host.loaded["fixture/m5"].ui.as_ref().unwrap();
    assert_eq!(binding.namespace, "m5");
    assert_eq!(binding.surfaces[0].fallback, None);
    assert_eq!(binding.surfaces[1].fallback, Some(UiFallback::UnknownDock));
    assert_eq!(binding.surfaces[2].fallback, Some(UiFallback::UnknownBody));
    assert_eq!(binding.controls[0].fallback, Some(UiFallback::OpaqueControl));
    drop(components);

    std::fs::write(file, ui.replace("weave-agent-ui/1", "weave-agent-ui/2")).unwrap();
    let (_, refused) = load(&mut host(), &[root]);
    let line = refused.sets.first().unwrap();
    assert_eq!(line.outcome, Outcome::Refused, "{refused:?}");
    assert!(line.findings.iter().any(|finding| finding.rule == "WL329"
        && finding.message.contains("weave-agent-ui/1")
        && finding.message.contains("weave-agent-ui/2")));
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn hard_killing_the_host_ends_its_service_process() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Command, Stdio};

    const HELPER: &str = "WEAVE_M5_TEST_ORPHAN_HOST";
    if std::env::var_os(HELPER).is_some() {
        let root = scratch("m5-orphan");
        fixture(&root);
        let mut plugin_host = host();
        let (components, report) = load(&mut plugin_host, &[root]);
        assert_eq!(report.get("fixture/m5").unwrap().outcome, Outcome::Loaded, "{report:?}");
        let mut doc = Doc::new(&components.registry);
        let uid = doc.add("M5Counter");
        let Value::Int(pid) = doc.request(&uid, "pid") else { panic!("no service pid") };
        let Value::Str(grandchild) = doc.request(&uid, "arg") else { panic!("no grandchild pid") };
        println!("M5_SERVICE_PID={pid}:{grandchild}");
        std::io::stdout().flush().unwrap();
        let _ = std::io::stdin().read(&mut [0]);
        return;
    }

    let mut helper = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "hard_killing_the_host_ends_its_service_process", "--nocapture"])
        .env(HELPER, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let output = helper.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            if let Some((direct, grandchild)) =
                line.strip_prefix("M5_SERVICE_PID=").and_then(|ids| ids.split_once(':'))
            {
                if let (Ok(direct), Ok(grandchild)) = (direct.parse::<u32>(), grandchild.parse::<u32>()) {
                    let _ = tx.send((direct, grandchild));
                }
                return;
            }
        }
    });
    let (direct, grandchild) = rx.recv_timeout(SERVICE_START_DEADLINE).unwrap_or_else(|error| {
        let status = helper.try_wait();
        let _ = helper.kill();
        let _ = helper.wait();
        panic!("service helper did not report process IDs: {error}; helper status: {status:?}");
    });
    check_orphan_processes(&mut helper, direct, grandchild);
}

#[cfg(windows)]
fn check_orphan_processes(helper: &mut std::process::Child, direct: u32, grandchild: u32) {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
    };

    const SYNCHRONIZE: u32 = 0x0010_0000;
    let process = unsafe { OpenProcess(SYNCHRONIZE, 0, direct) };
    let grandchild = unsafe { OpenProcess(SYNCHRONIZE | PROCESS_TERMINATE, 0, grandchild) };
    helper.kill().unwrap();
    helper.wait().unwrap();
    assert!(!process.is_null() && !grandchild.is_null());
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    let grandchild = unsafe { OwnedHandle::from_raw_handle(grandchild) };
    let direct = unsafe { WaitForSingleObject(process.as_raw_handle(), 8000) };
    let survived = unsafe { WaitForSingleObject(grandchild.as_raw_handle(), 0) };
    unsafe { TerminateProcess(grandchild.as_raw_handle(), 1) };
    assert_eq!(direct, WAIT_OBJECT_0);
    assert_eq!(survived, WAIT_TIMEOUT, "the plugin's own child keeps running");
}

#[cfg(target_os = "linux")]
fn check_orphan_processes(helper: &mut std::process::Child, direct: u32, grandchild: u32) {
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

    fn open(pid: u32) -> io::Result<OwnedFd> {
        // A pidfd identifies the original process even after its pid is reused,
        // and becomes readable when it exits, including before it is reaped.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0u32) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { OwnedFd::from_raw_fd(fd as i32) })
    }

    fn exited(process: &OwnedFd, timeout: Duration) -> io::Result<bool> {
        let deadline = Instant::now() + timeout;
        let mut waiter = libc::pollfd { fd: process.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match unsafe { libc::poll(&mut waiter, 1, remaining.as_millis() as i32) } {
                0 => return Ok(false),
                ready if ready > 0 => return Ok(waiter.revents & libc::POLLIN != 0),
                _ => {
                    let error = io::Error::last_os_error();
                    if error.kind() != io::ErrorKind::Interrupted {
                        return Err(error);
                    }
                }
            }
        }
    }

    let process = open(direct);
    let grandchild = open(grandchild);
    helper.kill().unwrap();
    helper.wait().unwrap();
    let process = process.unwrap();
    let grandchild = grandchild.unwrap();
    let direct = exited(&process, Duration::from_secs(8));
    let survived = exited(&grandchild, Duration::ZERO);
    unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            grandchild.as_raw_fd(),
            libc::SIGKILL,
            std::ptr::null::<libc::siginfo_t>(),
            0u32,
        )
    };
    assert!(direct.unwrap(), "the service must exit with its host");
    assert!(!survived.unwrap(), "the plugin's own child keeps running");
}

/// The panels of a service name nodes by document uid, so every call says
/// which node it is for, also after the node was deleted and brought back.
#[test]
fn a_service_is_told_the_document_uid_of_the_calling_node() {
    let root = scratch("m5-uid");
    fixture(&root);
    let mut plugin_host = host();
    let (mut components, report) = load(&mut plugin_host, std::slice::from_ref(&root));
    assert_eq!(report.get("fixture/m5").unwrap().outcome, Outcome::Loaded, "{report:?}");
    let mut doc = Doc::new(&components.registry);
    components.attach(doc.engine.clone());
    let first = doc.add("M5Counter");
    let second = doc.add("M5Second");
    assert_eq!(doc.request(&first, "uid"), Value::str(&first));
    set_dirty(&mut doc, &second);
    assert_eq!(doc.request(&second, "uid"), Value::str(&second));
    assert_eq!(doc.request(&second, "hook_uid"), Value::str(&first), "the first node's after-run hook");
    assert!(doc.undo() && doc.redo(), "the second node goes and comes back");
    assert_eq!(doc.request(&second, "uid"), Value::str(&second));
}
