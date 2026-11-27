// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Opaque-box consumer tests for `weave-control` extensible namespace dispatch
//! (`Session::register_namespace`) and `Context`/`Flight` live mid-compute
//! streaming (`node.live` >= 20 Hz, cancellation reporting).

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use serde_json::json;
    use weave_control::native::NativeSession;
    use weave_control::{Control, RpcError, Session};

    #[test]
    fn register_namespace_dispatches_and_guards_collisions() {
        let mut session = NativeSession::with_catalog();
        // Built-in namespaces must be rejected.
        for builtin in ["weave", "graph", "node", "wire", "history", "events", "session", "plugins"] {
            assert!(
                session
                    .register_namespace(builtin, |_method, _params| Ok(json!({})))
                    .is_err(),
                "built-in namespace {builtin:?} must not be overridable"
            );
        }

        // Valid custom namespace registration and dispatch.
        session
            .register_namespace("acme", |method, params| match method {
                "ping" => Ok(json!({"pong": true, "echo": params})),
                other => Err(RpcError::new(
                    RpcError::METHOD_NOT_FOUND,
                    format!("unknown acme.{other}"),
                )),
            })
            .expect("custom namespace registration should succeed");

        // Duplicate custom namespace registration must fail.
        assert!(
            session
                .register_namespace("acme", |_m, _p| Ok(json!({})))
                .is_err(),
            "duplicate custom namespace must be rejected"
        );

        let mut control = Control::new().with_drafts(true);
        let res = control
            .call(&mut session, "acme.ping", &json!({"n": 42}))
            .expect("acme.ping should dispatch");
        assert_eq!(res["pong"], json!(true));
        assert_eq!(res["echo"]["n"], json!(42));

        let err = control
            .call(&mut session, "acme.missing", &json!({}))
            .expect_err("unknown method on custom namespace should return METHOD_NOT_FOUND");
        assert_eq!(err.code, RpcError::METHOD_NOT_FOUND);
    }

    #[test]
    fn register_namespace_rejects_empty_and_dotted_prefix() {
        let mut session = NativeSession::with_catalog();
        for bad in ["", "a.b", "acme.", ".acme"] {
            assert!(
                session
                    .register_namespace(bad, |_m, _p| Ok(json!({})))
                    .is_err(),
                "invalid namespace prefix {bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn custom_namespace_does_not_deadlock_while_flight_runs() {
        let mut session = NativeSession::with_catalog();
        let flag = Arc::new(AtomicBool::new(false));
        let flag_clone = Arc::clone(&flag);
        session
            .register_namespace("acme", move |method, _params| {
                if method == "wake" {
                    flag_clone.store(true, Ordering::SeqCst);
                    return Ok(json!({"woken": true}));
                }
                Ok(json!({}))
            })
            .expect("register acme");

        let mut control = Control::new().with_drafts(true);
        let added = control
            .call(
                &mut session,
                "node.add",
                &json!({"kind": "weave.demo.slow", "params": {"duration_s": 0.4}, "pos": [0, 0]}),
            )
            .expect("add slow task");
        assert!(added["uid"].is_string());

        let started = control
            .call(&mut session, "graph.start", &json!({}))
            .expect("graph.start");
        assert!(!started["started"].as_array().unwrap().is_empty());

        let t0 = Instant::now();
        let wake = control
            .call(&mut session, "acme.wake", &json!({}))
            .expect("acme.wake must respond immediately without waiting for job completion");
        assert_eq!(wake["woken"], json!(true));
        assert!(flag.load(Ordering::SeqCst));
        assert!(
            t0.elapsed() < Duration::from_millis(250),
            "custom namespace blocked on background job"
        );
    }

    #[test]
    fn slow_task_cancelled_mid_stream_reports_cancelled_error() {
        let mut session = NativeSession::with_catalog();
        let mut control = Control::new().with_drafts(true);
        control
            .call(&mut session, "weave.handshake", &json!({"revision": "1.1-draft"}))
            .expect("handshake");
        let added = control
            .call(
                &mut session,
                "node.add",
                &json!({
                    "kind": "weave.demo.slow",
                    "params": {"duration_s": 4.0, "respect_cancel": true, "fail_at_end": false},
                    "pos": [0, 0]
                }),
            )
            .expect("add SlowTask");
        let uid = added["uid"].as_str().expect("uid").to_string();
        control
            .call(&mut session, "graph.start", &json!({}))
            .expect("start SlowTask");

        let live_deadline = Instant::now() + Duration::from_millis(2000);
        let mut live_seen = false;
        while Instant::now() < live_deadline {
            let _ = control
                .call(&mut session, "graph.start", &json!({}))
                .expect("step flight");
            let taken = control
                .call(&mut session, "events.take", &json!({}))
                .expect("events.take");
            if taken["events"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|e| e.to_string().to_ascii_lowercase().contains("live"))
            {
                live_seen = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(live_seen, "expected node.live frames before cancelling SlowTask");

        let t_cancel = Instant::now();
        session
            .graph(&mut |eng, doc| {
                let id = doc.resolve(eng, &uid)?;
                let _ = eng.cancel(id);
                Ok(())
            })
            .expect("eng.cancel");

        let stop_deadline = Instant::now() + Duration::from_millis(1500);
        let mut finished = false;
        let mut failed_event = false;
        while Instant::now() < stop_deadline {
            let step = control
                .call(&mut session, "graph.start", &json!({}))
                .expect("step after cancel");
            let taken = control
                .call(&mut session, "events.take", &json!({}))
                .expect("events.take");
            if taken["events"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|e| e["kind"] == "failed" && e["uid"] == uid)
            {
                failed_event = true;
            }
            if step["finished"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|u| u.as_str() == Some(&uid))
            {
                finished = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(finished, "cancelled SlowTask did not finish within 1.5s");
        assert!(t_cancel.elapsed() < Duration::from_millis(1500));
        assert!(failed_event, "expected failed event on cancelled SlowTask");

        let desc = control
            .call(&mut session, "node.describe", &json!({"uid": uid}))
            .expect("node.describe");
        assert_eq!(desc["state"], json!("ERROR"));
        assert_eq!(desc["error"]["message"], json!("cancelled"));
    }
}
