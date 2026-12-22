//! Checks, before watching, that the operator may do everything it needs in the watched namespace.

use k8s_openapi::api::authorization::v1::{
    ResourceAttributes, SelfSubjectAccessReview, SelfSubjectAccessReviewSpec,
};
use kube::api::PostParams;
use kube::{Api, Client};

use super::crd::GROUP;

/// (API group, resource, verb) the controller uses in a namespace holding RealIpMiddlewares.
pub const REQUIRED: &[(&str, &str, &str)] = &[
    (GROUP, "realipmiddlewares", "list"),
    (GROUP, "realipmiddlewares", "watch"),
    (GROUP, "realipmiddlewares/status", "patch"),
    (GROUP, "realipmiddlewares/finalizers", "update"),
    ("traefik.io", "middlewares", "get"),
    ("traefik.io", "middlewares", "list"),
    ("traefik.io", "middlewares", "watch"),
    ("traefik.io", "middlewares", "create"),
    ("traefik.io", "middlewares", "patch"),
    ("events.k8s.io", "events", "create"),
];

/// The required permissions this identity does not have in `namespace` (`None` = cluster-wide).
pub async fn missing(client: &Client, namespace: Option<&str>) -> Result<Vec<String>, kube::Error> {
    let api: Api<SelfSubjectAccessReview> = Api::all(client.clone());
    let mut out = Vec::new();
    for &(group, resource, verb) in REQUIRED {
        let (res, sub) = match resource.split_once('/') {
            Some((r, s)) => (r, Some(s.to_string())),
            None => (resource, None),
        };
        let review = SelfSubjectAccessReview {
            spec: SelfSubjectAccessReviewSpec {
                resource_attributes: Some(ResourceAttributes {
                    group: Some(group.to_string()),
                    resource: Some(res.to_string()),
                    subresource: sub,
                    verb: Some(verb.to_string()),
                    namespace: namespace.map(str::to_string),
                    ..Default::default()
                }),
                ..Default::default()
            },
            ..Default::default()
        };
        let result = api.create(&PostParams::default(), &review).await?;
        if !result.status.is_some_and(|s| s.allowed) {
            out.push(format!("{verb} {resource}"));
        }
    }
    Ok(out)
}

/// The operator-facing explanation for missing permissions.
pub fn explain(namespace: Option<&str>, missing: &[String]) -> String {
    match namespace {
        Some(ns) => format!(
            "cannot manage RealIpMiddlewares in namespace {ns}: missing {}. Bind the ClusterRole traefik-real-ip-operator to this operator's ServiceAccount with a RoleBinding in {ns}",
            missing.join(", ")
        ),
        None => format!(
            "cannot manage RealIpMiddlewares cluster-wide: missing {}. Bind the ClusterRole traefik-real-ip-operator with a ClusterRoleBinding",
            missing.join(", ")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explanation_names_the_fix() {
        let m = explain(Some("traefik"), &["patch middlewares".into()]);
        assert!(m.contains("namespace traefik"));
        assert!(m.contains("missing patch middlewares"));
        assert!(m.contains("RoleBinding in traefik"));
    }

    #[test]
    fn required_matches_the_released_cluster_role() {
        let rbac = include_str!("../../../../deploy/rbac.yaml");
        for (group, resource, verb) in REQUIRED {
            let block = rbac
                .split("- apiGroups: [")
                .find(|b| {
                    b.starts_with(&format!("{group}]"))
                        && b.contains(&format!("resources: [{resource}]"))
                })
                .unwrap_or_else(|| panic!("{group} {resource} not in deploy/rbac.yaml"));
            let verbs = block
                .split("verbs: [")
                .nth(1)
                .and_then(|v| v.split(']').next())
                .unwrap_or_default();
            assert!(
                verbs.split(',').any(|v| v.trim() == *verb),
                "deploy/rbac.yaml does not grant {verb} {resource}"
            );
        }
    }
}
