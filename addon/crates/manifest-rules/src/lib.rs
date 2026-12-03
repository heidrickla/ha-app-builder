//! The manifest rules: services, sensitive access, selectors, owned domains and hosts.
//! The builder, the sample checker in `tools/samples` and the integration's Python port
//! (tested against `tests/fixtures/manifest_rules.json`) apply this one set of decisions.

mod access;
mod call;
mod catalogue;
mod rules;

pub use access::{Access, Grant, Scope, Store};
pub use call::{
    BOUNDED_RESPONSE_SERVICES, CallPlan, DATA_REACH_SERVICES, Devices, GENERIC_TARGET_SERVICES,
    MAX_EXPANDED, Members, NO_TARGET_ALLOWED, RESOLVING_SELECTORS, Refusal, Resolve, TARGET_KEYS,
    acts_indirectly, call_plan, call_refusal, cover_sensitive, covered_runtime, entity_id_arg,
    entity_needs_grant, expand_members, hands_text_to_agent, has_grant, intrinsically_sensitive,
    mobile_app_description, no_members, no_target_allowed, read_matches, resolving,
    service_reasons, sibling_sensitive, target_ids,
};
pub use catalogue::{
    CORE_SERVICE_DOMAINS, Catalogue, HELPER_DOMAINS, OTHER_ENTITY_DOMAINS, Service,
    ServiceResponse, catalogue_spec,
};
pub use rules::{
    ClassOf, MOBILE_APP, OWNABLE, OWNED_TRIGGER_PLATFORMS, PROXY_DOMAINS, RISKY_COVER_CLASSES,
    SENSITIVE_DOMAINS, SENSITIVE_READS, SENSITIVE_SERVICE_DOMAINS, SENSITIVE_SERVICES, Sel,
    access_errors, access_errors_needing, access_errors_with, app_key, covered, domain_of,
    grant_errors, is_host, is_slug, markup_ok, no_class, owned_prefix, owns_errors, parse_entity,
    parse_sel, prefix_conflict, required_sensitive, requires_errors, service_fields,
    service_needs_grant, target_fits, target_ok,
};
