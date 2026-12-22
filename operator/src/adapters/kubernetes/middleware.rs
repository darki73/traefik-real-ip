//! The generated Traefik `Middleware` (traefik.io/v1alpha1).

use kube::api::{ApiResource, DynamicObject, GroupVersionKind};
use kube::{Resource, ResourceExt};
use serde_json::{Value, json};

use super::crd::RealIpMiddleware;
use traefik_real_ip::domain::Network;

pub const MANAGED_BY: &str = "traefik-real-ip-operator";

pub fn api_resource() -> ApiResource {
    ApiResource::from_gvk(&GroupVersionKind::gvk(
        "traefik.io",
        "v1alpha1",
        "Middleware",
    ))
}

/// The plugin configuration for `trusted`, checked by the plugin's own parser.
pub fn plugin_config(owner: &RealIpMiddleware, trusted: &[Network]) -> Result<Value, String> {
    let s = &owner.spec;
    let mut config = json!({
        "trustedProxies": trusted.iter().map(ToString::to_string).collect::<Vec<_>>(),
    });
    let fields = [
        (
            "clientIpHeader",
            s.client_ip_header.clone().map(Value::from),
        ),
        ("realIpHeader", s.real_ip_header.clone().map(Value::from)),
        ("stripUntrusted", s.strip_untrusted.map(Value::from)),
        ("forwardedFor", s.forwarded_for.map(Value::from)),
    ];
    for (k, v) in fields {
        if let Some(v) = v {
            config[k] = v;
        }
    }
    traefik_real_ip::config::parse(config.to_string().as_bytes()).map_err(|e| e.to_string())?;
    Ok(config)
}

/// The Middleware to apply: same name and namespace as its owner, owned by it.
pub fn desired(owner: &RealIpMiddleware, config: Value) -> Value {
    let owner_ref = owner.controller_owner_ref(&()).map(|mut r| {
        r.block_owner_deletion = Some(true);
        r
    });
    json!({
        "apiVersion": "traefik.io/v1alpha1",
        "kind": "Middleware",
        "metadata": {
            "name": owner.name_any(),
            "namespace": owner.namespace(),
            "labels": { "app.kubernetes.io/managed-by": MANAGED_BY },
            "ownerReferences": owner_ref.into_iter().collect::<Vec<_>>(),
        },
        "spec": { "plugin": { owner.spec.plugin.clone(): config } },
    })
}

/// Whether an existing Middleware belongs to `owner` (controller reference with its UID).
pub fn owned_by(existing: &DynamicObject, owner: &RealIpMiddleware) -> bool {
    let uid = owner.meta().uid.as_deref();
    existing
        .owner_references()
        .iter()
        .any(|r| r.controller == Some(true) && Some(r.uid.as_str()) == uid)
}

/// The trusted networks currently in an existing Middleware's plugin configuration.
pub fn current_trusted(existing: &DynamicObject, plugin: &str) -> Option<Vec<String>> {
    existing.data["spec"]["plugin"][plugin]["trustedProxies"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owner(spec: &str) -> RealIpMiddleware {
        let mut r = RealIpMiddleware::new("client-ip", serde_json::from_str(spec).unwrap());
        r.metadata.namespace = Some("traefik".into());
        r.metadata.uid = Some("uid-1".into());
        r
    }

    fn nets(v: &[&str]) -> Vec<Network> {
        v.iter().map(|s| s.parse().unwrap()).collect()
    }

    #[test]
    fn config_carries_only_set_options() {
        let o = owner(r#"{"trustedProxies":{"networks":["10.0.0.0/8"]},"forwardedFor":false}"#);
        let c = plugin_config(&o, &nets(&["10.0.0.0/8"])).unwrap();
        assert_eq!(
            c,
            json!({"trustedProxies":["10.0.0.0/8"],"forwardedFor":false})
        );
    }

    #[test]
    fn config_the_plugin_would_reject_is_refused() {
        let o =
            owner(r#"{"trustedProxies":{"networks":["10.0.0.0/8"]},"clientIpHeader":"X-Real-Ip"}"#);
        let e = plugin_config(&o, &nets(&["10.0.0.0/8"])).unwrap_err();
        assert!(e.contains("must differ"), "{e}");
        let o = owner(r#"{"trustedProxies":{"networks":["10.0.0.0/8"]}}"#);
        assert!(plugin_config(&o, &[]).is_err());
    }

    #[test]
    fn desired_middleware_is_owned() {
        let o = owner(r#"{"plugin":"rip","trustedProxies":{"networks":["10.0.0.0/8"]}}"#);
        let m = desired(&o, json!({"trustedProxies":["10.0.0.0/8"]}));
        assert_eq!(m["metadata"]["name"], "client-ip");
        assert_eq!(m["metadata"]["namespace"], "traefik");
        assert_eq!(m["metadata"]["ownerReferences"][0]["uid"], "uid-1");
        assert_eq!(m["metadata"]["ownerReferences"][0]["controller"], true);
        assert_eq!(
            m["spec"]["plugin"]["rip"]["trustedProxies"][0],
            "10.0.0.0/8"
        );

        let obj: DynamicObject = serde_json::from_value(m).unwrap();
        assert!(owned_by(&obj, &o));
        assert_eq!(
            current_trusted(&obj, "rip").unwrap(),
            vec!["10.0.0.0/8".to_string()]
        );
        let mut other = o.clone();
        other.metadata.uid = Some("uid-2".into());
        assert!(!owned_by(&obj, &other));
    }
}
