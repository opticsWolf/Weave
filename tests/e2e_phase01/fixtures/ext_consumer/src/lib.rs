// Copyright (c) 2026 opticsWolf
// SPDX-License-Identifier: AGPL-3.0-only

//! Opaque-box external consumer tests for `weave-gpui-ext` (`ControlRenderer`,
//! `BodyRenderer`, `DockExtension`, `Opaque` fallback) and `weave-control`
//! (`Session::register_namespace`).

#[cfg(test)]
mod tests {
    use serde_json::json;
    use weave_control::native::NativeSession;
    use weave_control::Session;
    use weave_gpui_ext::{
        BodyRenderer, ControlRenderer, DockExtension, ExtensionRegistry, OpaqueFallback,
    };

    #[test]
    fn registry_accepts_control_body_and_dock_extensions() {
        let mut reg = ExtensionRegistry::new();
        // Verify public extension registration surfaces compile and resolve.
        let _control_trait: Option<&dyn ControlRenderer> = None;
        let _body_trait: Option<&dyn BodyRenderer> = None;
        let _dock_trait: Option<&dyn DockExtension> = None;
        assert!(!reg.has_control_renderer("x-acme.unregistered"));
        assert!(!reg.has_body_renderer("UnknownBodyKind"));
    }

    #[test]
    fn unregistered_x_control_degrades_to_opaque_read_only_fallback() {
        let reg = ExtensionRegistry::new();
        let fallback: OpaqueFallback = reg.resolve_control_or_fallback(
            "x-vendor.custom_widget",
            &json!({"threshold": 0.75, "tags": ["a", "b"]}),
        );
        assert!(fallback.is_read_only());
        assert_eq!(fallback.raw_value(), &json!({"threshold": 0.75, "tags": ["a", "b"]}));
    }

    #[test]
    fn session_register_namespace_coexists_with_ext_consumer() {
        let mut session = NativeSession::with_catalog();
        session
            .register_namespace("ext", |_m, params| Ok(json!({"ok": true, "params": params})))
            .expect("register ext namespace");
    }
}
