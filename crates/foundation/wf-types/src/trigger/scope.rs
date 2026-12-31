//! Competition scopes for trigger templates.
//!
//! Templates that can match the same event instance compete for one winner.
//! A scope groups templates by event type plus the secondary name
//! discriminator, further split by execution-prefix overlap, by the exact
//! `metadata.hook_type` string on the `HOOK_TRIGGERED` audit event, and by
//! provably disjoint plain-literal metadata values. The hook-type dimension
//! is safe because the audit event carries exactly one hook type per fire
//! and a plain-string condition on it is an equality check: two templates
//! naming different hook types can never match the same audit event and
//! never compete. The literal-disjointness proof covers the decidable
//! subset only — both conditions pin the same metadata key to plain
//! literal values (no numeric-comparison or prefix conventions, no
//! expression-only pins) with empty intersection — and assumes publishers
//! stamp scalar metadata values (the audit hook-type list is
//! single-element by construction). Every other metadata or expression
//! combination stays conservative: grouping merges it, and orthogonal
//! subscriptions resolve through an explicit BestWin declaration with
//! distinct priorities or one aggregating action instead of inferred
//! disjointness.

use std::collections::HashMap;

use super::template::{TriggerDispatchMode, TriggerTemplate};

/// Competition scope key: templates sharing it may match the same event.
/// `hook_type` is populated only for `HOOK_TRIGGERED` conditions carrying
/// an exact plain-string `metadata.hook_type` (array / prefixed / numeric
/// conventions stay unkeyed and conservative); every other event type leaves
/// it `None`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TriggerScopeKey {
    pub event_type: String,
    pub event_name: Option<String>,
    pub hook_type: Option<String>,
}

/// Exact hook-type dimension of a condition, if keyable: `HOOK_TRIGGERED`
/// with a plain-string `metadata.hook_type` naming one hook point.
pub fn hook_type_dimension(condition: &super::TriggerCondition) -> Option<String> {
    if condition.event_type != crate::events::EventType::HookTriggered.as_str() {
        return None;
    }
    match condition.metadata.as_ref()?.get("hook_type")? {
        serde_json::Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

/// Whether two execution-prefix filters can match the same execution id.
/// An absent prefix matches every execution and therefore overlaps with
/// anything; two present prefixes overlap when one contains the other.
pub fn prefixes_overlap(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (None, _) | (_, None) => true,
        (Some(x), Some(y)) => x == y || x.starts_with(y) || y.starts_with(x),
    }
}

/// Literal values pinned by one metadata condition value, when every
/// element is a plain literal: strings without the numeric-comparison or
/// prefix conventions (and without a leading comparison marker at all),
/// numbers and booleans. Arrays read as the set of their literal
/// elements. Convention strings and nested shapes return `None` so the
/// pair stays conservative.
fn metadata_literal_set(
    value: &serde_json::Value,
) -> Option<std::collections::HashSet<serde_json::Value>> {
    fn plain_literal(value: &serde_json::Value) -> Option<serde_json::Value> {
        match value {
            serde_json::Value::String(s) => {
                let conventional = s.starts_with(">=")
                    || s.starts_with("<=")
                    || s.starts_with('>')
                    || s.starts_with('<')
                    || s.starts_with('^');
                if conventional {
                    None
                } else {
                    Some(value.clone())
                }
            }
            serde_json::Value::Number(_) | serde_json::Value::Bool(_) => Some(value.clone()),
            _ => None,
        }
    }
    match value {
        serde_json::Value::Array(items) if !items.is_empty() => {
            items
                .iter()
                .map(plain_literal)
                .collect::<Option<std::collections::HashSet<_>>>()
        }
        _ => plain_literal(value).map(|v| std::collections::HashSet::from([v])),
    }
}

/// Whether two conditions can never match the same event because they pin
/// one shared metadata key to disjoint plain-literal sets. Matching
/// requires every pinned key to equal its expected literal, so an event
/// satisfying both would need one scalar value in two disjoint sets.
/// The proof assumes scalar publisher values for the key (the audit
/// event's single-element hook-type list included); expression
/// conditions do not weaken it, since the metadata pins alone already
/// cannot both hold.
fn metadata_provably_disjoint(a: &super::TriggerCondition, b: &super::TriggerCondition) -> bool {
    let (Some(ma), Some(mb)) = (a.metadata.as_ref(), b.metadata.as_ref()) else {
        return false;
    };
    ma.iter().any(|(key, va)| {
        mb.get(key).is_some_and(
            |vb| match (metadata_literal_set(va), metadata_literal_set(vb)) {
                (Some(set_a), Some(set_b)) => set_a.is_disjoint(&set_b),
                _ => false,
            },
        )
    })
}

/// Whether a template takes part in competition: enabled templates carrying
/// a matchable condition. Disabled or condition-less templates never match
/// and are excluded from every scope.
pub fn competes(template: &TriggerTemplate) -> bool {
    template.enabled.unwrap_or(true) && template.condition.is_some()
}

/// Group template positions into competition scopes.
///
/// Only competing templates are grouped; each returned group holds indices
/// into the input slice. Templates sharing event type and secondary name
/// are merged transitively on prefix overlap, so a global template and a
/// prefixed one always land in one scope while disjoint prefixes split.
/// For the `HOOK_TRIGGERED` audit event the exact `metadata.hook_type`
/// string further splits scopes, except that an unkeyable condition (no
/// hook metadata, array value, prefix convention) overlaps every hook
/// dimension conservatively: it competes with all hook-specific scopes of
/// the same event.
pub fn scope_groups(templates: &[TriggerTemplate]) -> Vec<Vec<usize>> {
    let competing: Vec<usize> = templates
        .iter()
        .enumerate()
        .filter(|(_, t)| competes(t))
        .map(|(i, _)| i)
        .collect();
    let mut parent: HashMap<usize, usize> = competing.iter().map(|&i| (i, i)).collect();
    fn find(parent: &mut HashMap<usize, usize>, x: usize) -> usize {
        let root = *parent.get(&x).unwrap_or(&x);
        if root == x {
            return x;
        }
        let resolved = find(parent, root);
        parent.insert(x, resolved);
        resolved
    }
    /// Whether two hook-type dimensions can match the same audit event:
    /// equal exact values overlap; an unkeyable (`None`) dimension overlaps
    /// everything conservatively.
    fn hook_dimensions_overlap(a: Option<&str>, b: Option<&str>) -> bool {
        match (a, b) {
            (Some(x), Some(y)) => x == y,
            _ => true,
        }
    }

    /// Whether the two templates can match one event instance at all:
    /// hook dimensions and metadata literal pins may rule the pair out,
    /// execution prefixes may let it through.
    fn may_co_match(a: &TriggerTemplate, b: &TriggerTemplate) -> bool {
        let ca = a.condition.as_ref().expect("competing template");
        let cb = b.condition.as_ref().expect("competing template");
        if !hook_dimensions_overlap(
            hook_type_dimension(ca).as_deref(),
            hook_type_dimension(cb).as_deref(),
        ) {
            return false;
        }
        if metadata_provably_disjoint(ca, cb) {
            return false;
        }
        prefixes_overlap(
            ca.execution_prefix.as_deref(),
            cb.execution_prefix.as_deref(),
        )
    }
    let key_of = |t: &TriggerTemplate| {
        let condition = t
            .condition
            .as_ref()
            .expect("competing template has a condition");
        TriggerScopeKey {
            event_type: condition.event_type.clone(),
            event_name: condition.event_name.clone(),
            hook_type: hook_type_dimension(condition),
        }
    };
    for (a_pos, &a) in competing.iter().enumerate() {
        for &b in &competing[a_pos + 1..] {
            let ka = key_of(&templates[a]);
            let kb = key_of(&templates[b]);
            if ka.event_type != kb.event_type || ka.event_name != kb.event_name {
                continue;
            }
            if may_co_match(&templates[a], &templates[b]) {
                let ra = find(&mut parent, a);
                let rb = find(&mut parent, b);
                if ra != rb {
                    parent.insert(ra, rb);
                }
            }
        }
    }
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in competing {
        let root = find(&mut parent, i);
        groups.entry(root).or_default().push(i);
    }
    groups.into_values().collect()
}

/// One template's subscribable position: read-only view over the
/// competition scope key plus the template's own dispatch attributes.
/// Backs the subscription-listing query (by event type and secondary
/// discriminator); it never affects matching or execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionEntry {
    pub template_name: String,
    pub event_type: String,
    pub event_name: Option<String>,
    pub execution_prefix: Option<String>,
    pub priority: Option<i32>,
    pub dispatch_mode: Option<TriggerDispatchMode>,
    pub enabled: Option<bool>,
}

/// Summarize every template carrying a condition as a subscription entry,
/// in input order. Condition-less templates never match and are excluded.
pub fn summarize_subscriptions(templates: &[TriggerTemplate]) -> Vec<SubscriptionEntry> {
    templates
        .iter()
        .filter_map(|t| {
            let condition = t.condition.as_ref()?;
            Some(SubscriptionEntry {
                template_name: t.name.clone(),
                event_type: condition.event_type.clone(),
                event_name: condition.event_name.clone(),
                execution_prefix: condition.execution_prefix.clone(),
                priority: t.priority,
                dispatch_mode: t.dispatch_mode,
                enabled: t.enabled,
            })
        })
        .collect()
}

/// Query the subscription view by event type and optional secondary
/// discriminator (`event_name`). `None` event name matches entries with any
/// (or no) secondary name; pass `Some` to narrow to one discriminator.
pub fn query_subscriptions(
    templates: &[TriggerTemplate],
    event_type: &str,
    event_name: Option<&str>,
) -> Vec<SubscriptionEntry> {
    summarize_subscriptions(templates)
        .into_iter()
        .filter(|e| {
            e.event_type == event_type
                && event_name.is_none_or(|want| e.event_name.as_deref() == Some(want))
        })
        .collect()
}

/// Resolved dispatch mode of one scope plus the declarations behind it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedScopeMode {
    Unique,
    BestWin,
}

/// Resolve the dispatch mode of a scope from its member declarations.
/// Any BestWin declaration switches the scope; an explicit Unique mixed
/// with BestWin is reported with both sides so the caller can reject it.
pub fn resolve_scope_mode<'a>(
    group: &[&'a TriggerTemplate],
) -> Result<ResolvedScopeMode, (Vec<&'a TriggerTemplate>, Vec<&'a TriggerTemplate>)> {
    let mut best_win = Vec::new();
    let mut unique = Vec::new();
    for template in group {
        match template
            .dispatch_mode
            .unwrap_or(TriggerDispatchMode::Unique)
        {
            TriggerDispatchMode::BestWin => best_win.push(*template),
            TriggerDispatchMode::Unique => unique.push(*template),
        }
    }
    if !best_win.is_empty() && !unique.iter().any(|t| t.dispatch_mode.is_some()) {
        return Ok(ResolvedScopeMode::BestWin);
    }
    if !best_win.is_empty() {
        return Err((unique, best_win));
    }
    Ok(ResolvedScopeMode::Unique)
}

/// One load-time violation found inside a competition scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScopeViolation {
    /// More than one subscriber under the default Unique mode.
    UniqueMultiSubscriber { names: Vec<String> },
    /// BestWin subscriber without an explicit priority.
    MissingPriority { name: String },
    /// BestWin subscribers sharing one explicit priority value.
    DuplicatePriority { priority: i32, names: Vec<String> },
    /// Explicit Unique mixed with BestWin in one scope.
    ConflictingMode {
        unique_names: Vec<String>,
        best_win_names: Vec<String>,
    },
}

/// Check one scope group and report every violation it contains.
pub fn check_scope_group(group: &[&TriggerTemplate]) -> Vec<ScopeViolation> {
    if group.len() <= 1 {
        if let Some(only) = group.first() {
            if only.dispatch_mode == Some(TriggerDispatchMode::BestWin) && only.priority.is_none() {
                return vec![ScopeViolation::MissingPriority {
                    name: only.name.clone(),
                }];
            }
        }
        return Vec::new();
    }
    match resolve_scope_mode(group) {
        Err((unique, best_win)) => vec![ScopeViolation::ConflictingMode {
            unique_names: unique.iter().map(|t| t.name.clone()).collect(),
            best_win_names: best_win.iter().map(|t| t.name.clone()).collect(),
        }],
        Ok(ResolvedScopeMode::Unique) => vec![ScopeViolation::UniqueMultiSubscriber {
            names: group.iter().map(|t| t.name.clone()).collect(),
        }],
        Ok(ResolvedScopeMode::BestWin) => {
            let mut violations = Vec::new();
            for template in group {
                if template.priority.is_none() {
                    violations.push(ScopeViolation::MissingPriority {
                        name: template.name.clone(),
                    });
                }
            }
            let mut by_priority: HashMap<i32, Vec<String>> = HashMap::new();
            for template in group {
                if let Some(priority) = template.priority {
                    by_priority
                        .entry(priority)
                        .or_default()
                        .push(template.name.clone());
                }
            }
            for (priority, names) in &by_priority {
                if names.len() > 1 {
                    violations.push(ScopeViolation::DuplicatePriority {
                        priority: *priority,
                        names: names.clone(),
                    });
                }
            }
            violations
        }
    }
}

/// Render a violation as a configuration error message naming the scope,
/// the templates involved, and the way out.
pub fn violation_message(key: &TriggerScopeKey, violation: &ScopeViolation) -> String {
    let mut scope = match &key.event_name {
        Some(name) => format!("event '{}' name '{}'", key.event_type, name),
        None => format!("event '{}'", key.event_type),
    };
    if let Some(hook) = &key.hook_type {
        scope = format!("{scope} hook '{hook}'");
    }
    match violation {
        ScopeViolation::UniqueMultiSubscriber { names } => format!(
            "multiple trigger templates [{}] subscribe to {} which defaults to unique dispatch; merge them into one template, declare best_win dispatch with distinct priorities, fold the fan-out into a single aggregating action that distributes internally, or split the subscriptions onto provably disjoint metadata values",
            names.join(", "),
            scope,
        ),
        ScopeViolation::MissingPriority { name } => format!(
            "trigger '{}' on {} declares best_win dispatch but sets no explicit priority; set a priority that differs from every other subscriber of the same scope",
            name, scope,
        ),
        ScopeViolation::DuplicatePriority { priority, names } => format!(
            "trigger templates [{}] on {} share priority {}; subscribers of one scope must declare distinct priorities so the winner is explicit",
            names.join(", "),
            scope,
            priority,
        ),
        ScopeViolation::ConflictingMode {
            unique_names,
            best_win_names,
        } => format!(
            "trigger templates [{}] declare unique dispatch while [{}] on {} declare best_win; subscribers of one scope must agree on the dispatch mode",
            unique_names.join(", "),
            best_win_names.join(", "),
            scope,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trigger::TriggerCondition;

    fn template(
        name: &str,
        event_type: &str,
        event_name: Option<&str>,
        prefix: Option<&str>,
        priority: Option<i32>,
        mode: Option<TriggerDispatchMode>,
    ) -> TriggerTemplate {
        TriggerTemplate {
            producer: None,
            source_id: None,
            source_version: None,
            name: name.to_string(),
            description: None,
            condition: Some(TriggerCondition {
                event_type: event_type.to_string(),
                event_name: event_name.map(str::to_string),
                condition: None,
                metadata: None,
                metadata_exists: None,
                execution_prefix: prefix.map(str::to_string),
            }),
            action: None,
            enabled: None,
            max_triggers: None,
            priority,
            dispatch_mode: mode,
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn absent_prefix_overlaps_everything() {
        assert!(prefixes_overlap(None, None));
        assert!(prefixes_overlap(None, Some("agent-")));
        assert!(prefixes_overlap(Some("agent-"), None));
        assert!(prefixes_overlap(Some("agent-"), Some("agent-")));
        assert!(prefixes_overlap(Some("agent-"), Some("agent-a-")));
        assert!(prefixes_overlap(Some("agent-a-"), Some("agent-")));
        assert!(!prefixes_overlap(Some("agent-a-"), Some("agent-b-")));
    }

    #[test]
    fn disjoint_prefixes_split_scopes() {
        let templates = [
            template("a", "NODE_COMPLETED", None, Some("exec-a-"), None, None),
            template("b", "NODE_COMPLETED", None, Some("exec-b-"), None, None),
        ];
        assert_eq!(scope_groups(&templates).len(), 2);
    }

    #[test]
    fn global_template_merges_with_prefixed_one() {
        let templates = [
            template("a", "NODE_COMPLETED", None, None, None, None),
            template("b", "NODE_COMPLETED", None, Some("exec-a-"), None, None),
        ];
        let groups = scope_groups(&templates);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].len(), 2);
    }

    #[test]
    fn event_name_splits_scopes() {
        let templates = [
            template("a", "NODE_CUSTOM_EVENT", Some("created"), None, None, None),
            template("b", "NODE_CUSTOM_EVENT", Some("updated"), None, None, None),
        ];
        assert_eq!(scope_groups(&templates).len(), 2);
    }

    #[test]
    fn hook_type_dimension_splits_audit_scopes() {
        use std::collections::HashMap;
        fn hooked(name: &str, hook: &str) -> TriggerTemplate {
            let mut t = template(name, "HOOK_TRIGGERED", None, None, None, None);
            t.condition.as_mut().expect("condition").metadata = Some(HashMap::from([(
                "hook_type".to_string(),
                serde_json::json!(hook),
            )]));
            t
        }
        let templates = [hooked("a", "AFTER_TOOL_CALL"), hooked("b", "AFTER_AGENT")];
        assert_eq!(scope_groups(&templates).len(), 2);
        let same = [
            hooked("a", "AFTER_TOOL_CALL"),
            hooked("c", "AFTER_TOOL_CALL"),
        ];
        assert_eq!(scope_groups(&same).len(), 1);
        // Non-string (array) hook conditions stay conservative: one scope.
        let mut array = hooked("d", "AFTER_TOOL_CALL");
        array.condition.as_mut().expect("condition").metadata = Some(HashMap::from([(
            "hook_type".to_string(),
            serde_json::json!(["AFTER_TOOL_CALL", "AFTER_AGENT"]),
        )]));
        assert_eq!(
            scope_groups(&[hooked("a", "AFTER_TOOL_CALL"), array]).len(),
            1
        );
    }

    #[test]
    fn disjoint_metadata_literals_split_scopes() {
        use std::collections::HashMap;
        fn statused(name: &str, status: serde_json::Value) -> TriggerTemplate {
            let mut t = template(name, "NODE_COMPLETED", None, None, None, None);
            t.condition.as_mut().expect("condition").metadata =
                Some(HashMap::from([("status".to_string(), status)]));
            t
        }
        // Disjoint plain literals on one shared key can never co-match.
        let completed = statused("a", serde_json::json!("completed"));
        let failed = statused("b", serde_json::json!("failed"));
        assert_eq!(scope_groups(&[completed.clone(), failed]).len(), 2);
        // The same literal still competes.
        assert_eq!(scope_groups(&[completed.clone(), completed]).len(), 1);
        // Convention strings are not literals: the proof stays out.
        let threshold = statused("c", serde_json::json!(">=1"));
        assert_eq!(
            scope_groups(&[statused("d", serde_json::json!("completed")), threshold]).len(),
            1
        );
        // Array pins read as literal sets: disjoint splits, intersecting merges.
        let mut hooked_array = template("e", "HOOK_TRIGGERED", None, None, None, None);
        hooked_array.condition.as_mut().expect("condition").metadata = Some(HashMap::from([(
            "hook_type".to_string(),
            serde_json::json!(["AFTER_AGENT", "AFTER_EXECUTE"]),
        )]));
        let mut hooked_plain = template("f", "HOOK_TRIGGERED", None, None, None, None);
        hooked_plain.condition.as_mut().expect("condition").metadata = Some(HashMap::from([(
            "hook_type".to_string(),
            serde_json::json!("AFTER_TOOL_CALL"),
        )]));
        assert_eq!(scope_groups(&[hooked_array.clone(), hooked_plain]).len(), 2);
        let mut hooked_hit = template("g", "HOOK_TRIGGERED", None, None, None, None);
        hooked_hit.condition.as_mut().expect("condition").metadata = Some(HashMap::from([(
            "hook_type".to_string(),
            serde_json::json!("AFTER_AGENT"),
        )]));
        assert_eq!(scope_groups(&[hooked_array, hooked_hit]).len(), 1);
    }

    #[test]
    fn disabled_and_condition_less_templates_are_excluded() {
        let mut templates = vec![
            template("a", "NODE_COMPLETED", None, None, None, None),
            template("b", "NODE_COMPLETED", None, None, None, None),
        ];
        templates[1].enabled = Some(false);
        assert_eq!(scope_groups(&templates).len(), 1);
        assert_eq!(scope_groups(&templates)[0], vec![0]);
    }

    #[test]
    fn unique_scope_with_two_subscribers_violates() {
        let templates = [
            template("a", "NODE_COMPLETED", None, None, None, None),
            template("b", "NODE_COMPLETED", None, None, None, None),
        ];
        let groups = scope_groups(&templates);
        assert_eq!(groups.len(), 1);
        let refs: Vec<&TriggerTemplate> = groups[0].iter().map(|&i| &templates[i]).collect();
        let violations = check_scope_group(&refs);
        assert_eq!(violations.len(), 1);
        assert!(matches!(
            violations[0],
            ScopeViolation::UniqueMultiSubscriber { .. }
        ));
    }

    #[test]
    fn best_win_requires_explicit_distinct_priorities() {
        let templates = [
            template(
                "a",
                "NODE_COMPLETED",
                None,
                None,
                None,
                Some(TriggerDispatchMode::BestWin),
            ),
            template(
                "b",
                "NODE_COMPLETED",
                None,
                None,
                Some(1),
                Some(TriggerDispatchMode::BestWin),
            ),
        ];
        let refs: Vec<&TriggerTemplate> = templates.iter().collect();
        let violations = check_scope_group(&refs);
        assert!(violations.iter().any(|v| matches!(
            v,
            ScopeViolation::MissingPriority { name } if name == "a"
        )));

        let templates = [
            template(
                "a",
                "NODE_COMPLETED",
                None,
                None,
                Some(1),
                Some(TriggerDispatchMode::BestWin),
            ),
            template(
                "b",
                "NODE_COMPLETED",
                None,
                None,
                Some(1),
                Some(TriggerDispatchMode::BestWin),
            ),
        ];
        let refs: Vec<&TriggerTemplate> = templates.iter().collect();
        let violations = check_scope_group(&refs);
        assert!(violations
            .iter()
            .any(|v| matches!(v, ScopeViolation::DuplicatePriority { priority: 1, .. })));

        let templates = [
            template(
                "a",
                "NODE_COMPLETED",
                None,
                None,
                Some(2),
                Some(TriggerDispatchMode::BestWin),
            ),
            template(
                "b",
                "NODE_COMPLETED",
                None,
                None,
                Some(1),
                Some(TriggerDispatchMode::BestWin),
            ),
        ];
        let refs: Vec<&TriggerTemplate> = templates.iter().collect();
        assert!(check_scope_group(&refs).is_empty());
    }

    #[test]
    fn conflicting_mode_declarations_violate() {
        let templates = [
            template(
                "a",
                "NODE_COMPLETED",
                None,
                None,
                Some(1),
                Some(TriggerDispatchMode::Unique),
            ),
            template(
                "b",
                "NODE_COMPLETED",
                None,
                None,
                Some(2),
                Some(TriggerDispatchMode::BestWin),
            ),
        ];
        let refs: Vec<&TriggerTemplate> = templates.iter().collect();
        let violations = check_scope_group(&refs);
        assert!(violations
            .iter()
            .any(|v| matches!(v, ScopeViolation::ConflictingMode { .. })));
    }

    #[test]
    fn subscription_view_queries_by_type_and_discriminator() {
        let templates = [
            template("a", "NODE_COMPLETED", None, None, None, None),
            template("b", "NODE_CUSTOM_EVENT", Some("created"), None, None, None),
            template("c", "NODE_CUSTOM_EVENT", Some("updated"), None, None, None),
        ];
        assert_eq!(summarize_subscriptions(&templates).len(), 3);
        assert_eq!(
            query_subscriptions(&templates, "NODE_COMPLETED", None).len(),
            1
        );
        assert_eq!(
            query_subscriptions(&templates, "NODE_CUSTOM_EVENT", None).len(),
            2
        );
        let created = query_subscriptions(&templates, "NODE_CUSTOM_EVENT", Some("created"));
        assert_eq!(created.len(), 1);
        assert_eq!(created[0].template_name, "b");
        assert!(query_subscriptions(&templates, "LLM_FAILED", None).is_empty());
    }

    #[test]
    fn subscription_view_excludes_condition_less_templates() {
        let mut templates = vec![template("a", "NODE_COMPLETED", None, None, None, None)];
        templates.push(TriggerTemplate {
            producer: None,
            source_id: None,
            source_version: None,
            name: "bare".to_string(),
            description: None,
            condition: None,
            action: None,
            enabled: None,
            max_triggers: None,
            priority: None,
            dispatch_mode: None,
            created_at: 0,
            updated_at: 0,
        });
        let entries = summarize_subscriptions(&templates);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].template_name, "a");
    }
}
