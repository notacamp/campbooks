//! The MCP tools: one per catalogued operation that opts MCP in
//! (`x-campbooks.mcp`), generated from the OpenAPI document (ADR 0013: the
//! document is the one catalogue; no tool is written by hand).
//!
//! A tool's name is its `operationId` with `.` as `_` (`tasks.create` is
//! `tasks_create`), its title the operation's summary, and its input schema
//! the operation's inputs as [`invoke`](campbooks_kernel::operations::invoke)
//! takes them: path parameters but the workspace (the agent's token names
//! it), query parameters and the JSON body's properties, as one object.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use campbooks_kernel::{
    auth::Principal,
    operations::{Catalogue, OperationInfo},
    tenancy::WORKSPACE_PATH_PARAM,
};
use serde_json::{Map, Value, json};

/// The scopes a tool may require: the kernel's allowlist
/// ([`MCP_SCOPES`](campbooks_kernel::operations::MCP_SCOPES)), which `cargo
/// xtask arch` holds the catalogue to. A tool requiring any other scope
/// (`identity:*`, `workspaces:write`, `admin:access`, one added later) is
/// never served, whatever a token holds.
pub use campbooks_kernel::operations::MCP_SCOPES as ALLOWED_SCOPES;

/// The longest tool name agents accept (`^[a-zA-Z0-9_-]{1,64}$`).
const MAX_NAME: usize = 64;

/// The prefix of a component schema reference in the OpenAPI document.
const COMPONENT: &str = "#/components/schemas/";

/// The prefix of the same reference inside a tool's input schema.
const DEFS: &str = "#/$defs/";

/// Whether `scope` is one a tool may require.
pub fn allowed(scope: &str) -> bool {
    ALLOWED_SCOPES.contains(&scope)
}

/// The tool name of an operation: its id with `.` as `_`.
pub fn tool_name(operation_id: &str) -> String {
    operation_id.replace('.', "_")
}

/// One tool.
#[derive(Debug, Clone)]
pub struct Tool {
    /// Its name (`tasks_create`).
    pub name: String,
    /// The operation it runs (`tasks.create`).
    pub operation: String,
    /// Whether it changes data.
    pub mutates: bool,
    /// The tool that takes back what it changes.
    pub undo: Option<String>,
    /// The scopes a token needs to see and call it.
    pub scopes: Vec<String>,
    /// The names its input may hold.
    pub arguments: BTreeSet<String>,
    /// Its definition, as `tools/list` shows it.
    pub definition: Value,
}

impl Tool {
    /// Whether `principal`'s token holds every scope the tool needs, each
    /// one an MCP scope.
    pub fn allowed(&self, principal: &Principal) -> bool {
        !self.scopes.is_empty()
            && self
                .scopes
                .iter()
                .all(|scope| allowed(scope) && principal.has_scope(scope))
    }
}

/// Every tool, by name.
#[derive(Debug, Clone, Default)]
pub struct Tools {
    by_name: BTreeMap<String, Tool>,
}

impl Tools {
    /// The tools of `catalogue`'s MCP operations, with their schemas from
    /// `spec` (the OpenAPI document as JSON). An operation that cannot be a
    /// tool is left out, with why in the second list.
    pub fn build(catalogue: &Catalogue, spec: &Value) -> (Self, Vec<String>) {
        let mcp: Vec<&OperationInfo> = catalogue
            .iter()
            .filter(|operation| operation.meta.as_ref().is_some_and(|meta| meta.mcp))
            .collect();
        let ids: BTreeSet<&str> = mcp.iter().map(|operation| operation.id.as_str()).collect();
        let mut tools = Self::default();
        let mut skipped = Vec::new();
        for operation in &mcp {
            match tool(operation, &mcp, &ids, spec) {
                Ok(tool) if tools.by_name.contains_key(&tool.name) => skipped.push(format!(
                    "{}: tool name `{}` is taken",
                    operation.id, tool.name
                )),
                Ok(tool) => {
                    tools.by_name.insert(tool.name.clone(), tool);
                }
                Err(why) => skipped.push(format!("{}: {why}", operation.id)),
            }
        }
        (tools, skipped)
    }

    /// The tool named `name`.
    pub fn get(&self, name: &str) -> Option<&Tool> {
        self.by_name.get(name)
    }

    /// The tools `principal` may see and call, by name.
    pub fn allowed<'a>(&'a self, principal: &'a Principal) -> impl Iterator<Item = &'a Tool> {
        self.by_name
            .values()
            .filter(move |tool| tool.allowed(principal))
    }

    /// Every tool, by name.
    pub fn iter(&self) -> impl Iterator<Item = &Tool> {
        self.by_name.values()
    }

    /// How many there are.
    pub fn len(&self) -> usize {
        self.by_name.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.by_name.is_empty()
    }
}

fn tool(
    operation: &OperationInfo,
    mcp: &[&OperationInfo],
    ids: &BTreeSet<&str>,
    spec: &Value,
) -> Result<Tool, String> {
    let meta = operation
        .meta
        .as_ref()
        .ok_or_else(|| "no x-campbooks".to_owned())?;
    if operation.scopes.is_empty() {
        return Err("it requires no scope".to_owned());
    }
    if let Some(scope) = operation.scopes.iter().find(|scope| !allowed(scope)) {
        return Err(format!("it requires `{scope}`, which is not an MCP scope"));
    }
    let name = tool_name(&operation.id);
    if name.is_empty()
        || name.len() > MAX_NAME
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(format!(
            "`{name}` is not a tool name (1 to 64 of a-z, 0-9, _ and -)"
        ));
    }
    let documented = spec
        .get("paths")
        .and_then(|paths| paths.get(&operation.path))
        .and_then(|item| item.get(operation.method.as_str().to_ascii_lowercase()))
        .ok_or_else(|| "not in the OpenAPI document".to_owned())?;
    let (input, arguments) = input_schema(operation, documented, spec)?;
    let undo = meta
        .undo
        .as_deref()
        .filter(|undo| ids.contains(undo))
        .map(tool_name);
    let undoes: Vec<String> = mcp
        .iter()
        .filter(|other| {
            other.meta.as_ref().and_then(|meta| meta.undo.as_deref()) == Some(operation.id.as_str())
                && other.id != operation.id
        })
        .map(|other| format!("`{}`", tool_name(&other.id)))
        .collect();
    let summary = text(documented, "summary");
    let mut description = summary.clone();
    let details = text(documented, "description");
    if !details.is_empty() && details != summary {
        if !description.is_empty() {
            description.push_str("\n\n");
        }
        description.push_str(&details);
    }
    let effect = match (meta.mutates, &undo) {
        (false, _) => "Reads only.".to_owned(),
        (true, Some(undo)) => format!("Changes data; undo with `{undo}`."),
        (true, None) if !undoes.is_empty() => {
            format!("Changes data: it takes back {}.", undoes.join(" or "))
        }
        (true, None) => "Changes data.".to_owned(),
    };
    if !description.is_empty() {
        description.push_str("\n\n");
    }
    description.push_str(&effect);
    let mut definition = json!({
        "name": name,
        "description": description,
        "inputSchema": input,
        "annotations": {
            "readOnlyHint": !meta.mutates,
            "destructiveHint": meta.mutates && destructive(operation),
            "idempotentHint": !meta.mutates,
            "openWorldHint": false,
        },
    });
    if !summary.is_empty() {
        definition["title"] = json!(summary.trim_end_matches('.'));
        definition["annotations"]["title"] = definition["title"].clone();
    }
    Ok(Tool {
        name,
        operation: operation.id.clone(),
        mutates: meta.mutates,
        undo,
        scopes: operation.scopes.clone(),
        arguments,
        definition,
    })
}

fn text(operation: &Value, key: &str) -> String {
    operation
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// The input schema of `operation` (`documented` is its OpenAPI object) and
/// the names it holds.
fn input_schema(
    operation: &OperationInfo,
    documented: &Value,
    spec: &Value,
) -> Result<(Value, BTreeSet<String>), String> {
    let mut properties = Map::new();
    let mut required = Vec::new();
    let mut add = |name: &str, schema: Value, needed: bool| -> Result<(), String> {
        if properties.insert(name.to_owned(), schema).is_some() {
            return Err(format!("the input `{name}` is named twice"));
        }
        if needed {
            required.push(Value::String(name.to_owned()));
        }
        Ok(())
    };
    let parameters = documented
        .get("parameters")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    for parameter in parameters {
        let name = parameter
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| "a parameter has no name".to_owned())?;
        let place = parameter.get("in").and_then(Value::as_str).unwrap_or("");
        let needed = match place {
            "path" if name == WORKSPACE_PATH_PARAM => continue,
            "path" => true,
            "query" => parameter.get("required").and_then(Value::as_bool) == Some(true),
            other => return Err(format!("the parameter `{name}` is in `{other}`")),
        };
        let mut schema = parameter
            .get("schema")
            .cloned()
            .unwrap_or_else(|| json!({}));
        if let (Some(described), Value::Object(fields)) =
            (parameter.get("description"), &mut schema)
        {
            fields
                .entry("description")
                .or_insert_with(|| described.clone());
        }
        add(name, schema, needed)?;
    }
    if operation.has_body {
        let schema = documented
            .pointer("/requestBody/content/application~1json/schema")
            .ok_or_else(|| "its body is not JSON".to_owned())?;
        let body = resolve(schema, spec)?;
        let fields = match body.get("properties").and_then(Value::as_object) {
            Some(fields) => fields.clone(),
            None if body.get("type").and_then(Value::as_str) == Some("object") => Map::new(),
            None => return Err("its body is not a JSON object with properties".to_owned()),
        };
        let needed: BTreeSet<&str> = body
            .get("required")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        for (name, schema) in fields {
            let needed = needed.contains(name.as_str());
            add(&name, schema, needed)?;
        }
    }
    let arguments: BTreeSet<String> = properties.keys().cloned().collect();
    let mut input = json!({
        "type": "object",
        "properties": properties,
        "additionalProperties": false,
    });
    if !required.is_empty() {
        input["required"] = Value::Array(required);
    }
    let defs = definitions(&input, spec)?;
    rewrite_refs(&mut input);
    if !defs.is_empty() {
        input["$defs"] = Value::Object(defs);
    }
    strip_examples(&mut input);
    Ok((input, arguments))
}

/// Drop OpenAPI's `example` keyword (no JSON Schema keyword; JSON Schema's is
/// `examples`) from `schema` and every schema in it, leaving a property or a
/// definition named `example` alone, and values (`enum`, `const`,
/// `default`, `examples`) as they are.
fn strip_examples(schema: &mut Value) {
    match schema {
        Value::Object(fields) => {
            fields.remove("example");
            for (key, value) in fields.iter_mut() {
                match (key.as_str(), value) {
                    (
                        "properties" | "patternProperties" | "$defs" | "definitions",
                        Value::Object(named),
                    ) => named.values_mut().for_each(strip_examples),
                    ("enum" | "const" | "default" | "examples", _) => {}
                    (_, value) => strip_examples(value),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(strip_examples),
        _ => {}
    }
}

/// Whether a change may remove something (MCP's `destructiveHint`): an
/// HTTP DELETE, or an operation whose verb deletes, trashes, removes or
/// discards.
fn destructive(operation: &OperationInfo) -> bool {
    let verb = operation.id.split_once('.').map_or("", |(_, verb)| verb);
    operation.method == axum::http::Method::DELETE
        || ["delete", "trash", "remove", "discard"]
            .iter()
            .any(|word| verb.starts_with(word))
}

/// `schema`, following a component reference (and a chain of them).
fn resolve<'a>(mut schema: &'a Value, spec: &'a Value) -> Result<&'a Value, String> {
    for _ in 0..16 {
        let Some(reference) = schema.get("$ref").and_then(Value::as_str) else {
            return Ok(schema);
        };
        schema = component(reference, spec)?;
    }
    Err("a reference loops".to_owned())
}

fn component<'a>(reference: &str, spec: &'a Value) -> Result<&'a Value, String> {
    let name = reference
        .strip_prefix(COMPONENT)
        .ok_or_else(|| format!("the reference `{reference}` is not a component schema"))?;
    spec.get("components")
        .and_then(|components| components.get("schemas"))
        .and_then(|schemas| schemas.get(name))
        .ok_or_else(|| format!("the component `{name}` is not in the document"))
}

/// Every component `schema` refers to, directly or through others, copied
/// with their references rewritten to `#/$defs/…` (each once, so a cycle
/// ends).
fn definitions(schema: &Value, spec: &Value) -> Result<Map<String, Value>, String> {
    let mut defs = Map::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    references(schema, &mut queue);
    while let Some(reference) = queue.pop_front() {
        let name = reference
            .strip_prefix(COMPONENT)
            .ok_or_else(|| format!("the reference `{reference}` is not a component schema"))?
            .to_owned();
        if defs.contains_key(&name) {
            continue;
        }
        let mut copied = component(&reference, spec)?.clone();
        references(&copied, &mut queue);
        rewrite_refs(&mut copied);
        defs.insert(name, copied);
    }
    Ok(defs)
}

/// Push every `$ref` of `value` onto `queue`.
fn references(value: &Value, queue: &mut VecDeque<String>) {
    match value {
        Value::Object(fields) => {
            for (key, field) in fields {
                match (key.as_str(), field) {
                    ("$ref", Value::String(reference)) => queue.push_back(reference.clone()),
                    _ => references(field, queue),
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| references(item, queue)),
        _ => {}
    }
}

/// Rewrite every component reference of `value` to `#/$defs/…`.
fn rewrite_refs(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (key, field) in fields.iter_mut() {
                match (key.as_str(), field) {
                    ("$ref", Value::String(reference)) => {
                        if let Some(name) = reference.strip_prefix(COMPONENT) {
                            *reference = format!("{DEFS}{name}");
                        }
                    }
                    (_, field) => rewrite_refs(field),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(rewrite_refs),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use campbooks_kernel::auth::{PrincipalKind, Scope};

    use super::*;

    /// The committed OpenAPI document: the catalogue the server composes.
    fn real() -> (Catalogue, Value) {
        let spec: Value =
            serde_json::from_str(include_str!("../../../../openapi/openapi.json")).unwrap();
        (Catalogue::from_json(&spec), spec)
    }

    fn principal(scopes: &[&str]) -> Principal {
        Principal {
            subject: "ana".to_owned(),
            kind: PrincipalKind::User,
            client_id: Some("dcr_AAAAAAAAAAAAAAAAAAAAAA".to_owned()),
            scopes: scopes.iter().map(|s| Scope::new(*s)).collect(),
            workspace: Some("w".to_owned()),
            email: None,
            email_verified: false,
            name: None,
            expires_at: None,
            issued_at: None,
            auth_time: None,
            sign_in: None,
        }
    }

    /// Every `$ref` of `value` resolves inside `root`.
    fn assert_refs_resolve(value: &Value, root: &Value, at: &str) {
        let mut queue = VecDeque::new();
        references(value, &mut queue);
        for reference in queue {
            let pointer = reference
                .strip_prefix('#')
                .unwrap_or_else(|| panic!("{at}: `{reference}` is not local"));
            assert!(
                pointer.starts_with("/$defs/") && root.pointer(pointer).is_some(),
                "{at}: `{reference}` does not resolve"
            );
        }
    }

    /// One tool of the real document: a valid name, a title, an input
    /// schema that is an object of its own (references resolved inside it,
    /// no workspace), honest annotations, and its effect said.
    fn assert_is_a_good_tool(tool: &Tool, tools: &Tools, catalogue: &Catalogue) {
        let at = &tool.name;
        assert!(!tool.name.is_empty() && tool.name.len() <= MAX_NAME, "{at}");
        assert!(
            tool.name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
            "{at}"
        );
        let definition = &tool.definition;
        assert_eq!(definition["name"], tool.name.as_str());
        assert!(
            definition["title"].as_str().is_some_and(|t| !t.is_empty()),
            "{at}"
        );
        let description = definition["description"].as_str().unwrap();
        let input = &definition["inputSchema"];
        assert_eq!(input["type"], "object", "{at}");
        assert_eq!(input["additionalProperties"], false, "{at}");
        assert!(input["properties"].is_object(), "{at}");
        assert!(
            input["properties"].get(WORKSPACE_PATH_PARAM).is_none(),
            "{at}: the workspace is the token's"
        );
        for required in input["required"].as_array().into_iter().flatten() {
            let required = required.as_str().unwrap();
            assert!(
                input["properties"].get(required).is_some(),
                "{at}: {required}"
            );
        }
        assert_refs_resolve(input, input, at);
        assert!(!input.to_string().contains(COMPONENT), "{at}");
        assert_eq!(definition["annotations"]["readOnlyHint"], !tool.mutates);
        assert_eq!(
            definition["annotations"]["destructiveHint"],
            tool.mutates && destructive(catalogue.get(&tool.operation).unwrap())
        );
        assert!(
            !input.to_string().contains("\"example\":"),
            "{at}: an OpenAPI example"
        );
        if tool.mutates {
            assert!(description.contains("Changes data"), "{at}: {description}");
            if let Some(undo) = &tool.undo {
                assert!(tools.get(undo).is_some(), "{at}: undo {undo}");
                assert!(description.contains(&format!("undo with `{undo}`")), "{at}");
            }
        } else {
            assert!(description.ends_with("Reads only."), "{at}: {description}");
        }
        assert!(!tool.scopes.is_empty(), "{at}: a tool needs a scope");
        assert!(tool.scopes.iter().all(|scope| allowed(scope)), "{at}");
        let operation = catalogue.get(&tool.operation).unwrap();
        for param in operation
            .path_params()
            .filter(|p| *p != WORKSPACE_PATH_PARAM)
        {
            assert!(tool.arguments.contains(param), "{at}: {param}");
        }
    }

    #[test]
    fn every_mcp_operation_of_the_real_document_is_a_tool() {
        let (catalogue, spec) = real();
        let (tools, skipped) = Tools::build(&catalogue, &spec);
        assert!(skipped.is_empty(), "operations left out: {skipped:#?}");
        let opted = catalogue
            .iter()
            .filter(|op| op.meta.as_ref().is_some_and(|meta| meta.mcp))
            .count();
        assert_eq!(tools.len(), opted);
        assert!((60..=80).contains(&tools.len()), "{} tools", tools.len());
        let mut names = BTreeSet::new();
        for tool in tools.iter() {
            assert!(names.insert(tool.name.clone()), "{} twice", tool.name);
            assert_is_a_good_tool(tool, &tools, &catalogue);
        }
        for expected in [
            "conversations_list",
            "conversations_archive",
            "tasks_create",
            "tasks_not_needed",
            "tasks_reopen",
            "schedule_update_event",
            "search_query",
        ] {
            assert!(tools.get(expected).is_some(), "{expected}");
        }
        for absent in [
            "conversations_send_draft",
            "workspaces_delete",
            "workspaces_list",
            "conversations_update_draft",
            "identity_list_consents",
            "changes_stream",
        ] {
            assert!(tools.get(absent).is_none(), "{absent}");
        }
        for (name, removes) in [
            ("conversations_delete_draft", true),
            ("schedule_delete_event", true),
            ("conversations_trash", true),
            ("conversations_remove_rule", true),
            ("conversations_archive", false),
            ("tasks_create", false),
            ("conversations_list", false),
        ] {
            let hint = &tools.get(name).unwrap().definition["annotations"]["destructiveHint"];
            assert_eq!(hint, removes, "{name}");
        }
        let create = tools.get("tasks_create").unwrap();
        assert_eq!(create.undo.as_deref(), Some("tasks_not_needed"));
        assert!(
            create.arguments.contains("utc_offset"),
            "query and body merge"
        );
        let reopen = tools.get("tasks_reopen").unwrap();
        assert!(reopen.undo.is_none());
        assert!(
            reopen.definition["description"]
                .as_str()
                .unwrap()
                .contains("takes back"),
            "{}",
            reopen.definition["description"]
        );
        let update = tools.get("schedule_update_event").unwrap();
        assert!(update.arguments.contains("occurrence") && update.arguments.contains("event_id"));
    }

    #[test]
    fn a_token_sees_the_tools_its_scopes_allow() {
        let (catalogue, spec) = real();
        let (tools, _) = Tools::build(&catalogue, &spec);
        let reader = principal(&["conversations:read"]);
        let names: BTreeSet<&str> = tools.allowed(&reader).map(|t| t.name.as_str()).collect();
        assert!(names.contains("conversations_list"));
        assert!(
            !names.contains("conversations_archive"),
            "needs conversations:write"
        );
        assert!(!names.contains("tasks_create"));
        assert!(tools.allowed(&principal(&[])).next().is_none());
    }

    /// Defence in depth: even an operation opting MCP in and a token holding
    /// the scope never make a tool of a scope outside the allowlist
    /// (account, workspace, app, connection or instance management, or a
    /// scope added later), nor of an operation needing no scope.
    #[test]
    fn only_mcp_scopes_make_tools_whatever_the_token_holds() {
        let meta = json!({"mutates": false, "automation": false, "assistant": true,
            "mcp": true, "risk": "low", "records": []});
        let op = |id: &str, scopes: Value| {
            json!({"get": {"operationId": id, "summary": "A read.",
                "security": [{"bearer": scopes}], "x-campbooks": meta}})
        };
        let mut paths = serde_json::Map::new();
        let refused = [
            ("identity.list_clients", "identity:clients"),
            ("workspaces.rename", "workspaces:write"),
            ("workspaces.members", "workspaces:admin"),
            ("system.overview", "admin:access"),
            ("connectors.remove", "connectors:write"),
            ("assistant.teach", "assistant:write"),
            ("invoices.list", "invoices:read"),
        ];
        for (i, (id, scope)) in refused.iter().enumerate() {
            paths.insert(
                format!("/api/v1/w/{{workspace_id}}/r{i}"),
                op(id, json!([scope])),
            );
        }
        paths.insert(
            "/api/v1/w/{workspace_id}/both".to_owned(),
            op("tasks.both", json!(["tasks:read", "system:read"])),
        );
        paths.insert(
            "/api/v1/w/{workspace_id}/none".to_owned(),
            json!({"get": {"operationId": "tasks.none", "summary": "A read.",
                "security": [], "x-campbooks": meta}}),
        );
        paths.insert(
            "/api/v1/w/{workspace_id}/ok".to_owned(),
            op("tasks.list", json!(["tasks:read"])),
        );
        let spec = json!({"paths": paths});
        let (tools, skipped) = Tools::build(&Catalogue::from_json(&spec), &spec);
        assert_eq!(tools.len(), 1, "{skipped:#?}");
        assert_eq!(skipped.len(), refused.len() + 2, "{skipped:#?}");
        let mut everything: Vec<&str> = refused.iter().map(|(_, scope)| *scope).collect();
        everything.extend(["tasks:read", "system:read"]);
        let holder = principal(&everything);
        let names: Vec<&str> = tools.allowed(&holder).map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["tasks_list"]);
        for scope in [
            "identity:read",
            "workspaces:admin",
            "connectors:write",
            "x:read",
        ] {
            assert!(!allowed(scope), "{scope}");
        }
        for scope in ["workspaces:read", "tasks:write", "conversations:send"] {
            assert!(allowed(scope), "{scope}");
        }
    }

    #[test]
    fn references_are_copied_once_and_cycles_end() {
        let meta = json!({"mutates": true, "automation": false, "assistant": true,
            "mcp": true, "risk": "low", "records": []});
        let spec = json!({
            "paths": {"/api/v1/w/{workspace_id}/trees/{tree_id}": {"post": {
                "operationId": "pages.plant",
                "summary": "Plant a tree.",
                "parameters": [
                    {"name": "workspace_id", "in": "path", "required": true,
                        "schema": {"$ref": "#/components/schemas/WorkspaceId"}},
                    {"name": "tree_id", "in": "path", "required": true,
                        "description": "The tree.", "schema": {"type": "string"}},
                    {"name": "dry", "in": "query", "required": false, "schema": {"type": "boolean"}},
                ],
                "requestBody": {"required": true, "content": {"application/json": {
                    "schema": {"$ref": "#/components/schemas/Plant"}}}},
                "security": [{"bearer": ["pages:write"]}],
                "x-campbooks": meta,
            }}},
            "components": {"schemas": {
                "WorkspaceId": {"type": "string"},
                "Plant": {"type": "object", "required": ["root"], "example": {"root": {}},
                    "properties": {"root": {"$ref": "#/components/schemas/Node"},
                        "note": {"type": ["string", "null"], "example": "Water it."},
                        "example": {"type": "boolean", "default": {"example": 1}}}},
                "Node": {"type": "object", "properties": {
                    "children": {"type": "array", "items": {"$ref": "#/components/schemas/Node"}},
                    "leaf": {"$ref": "#/components/schemas/Leaf"}}},
                "Leaf": {"type": "string"},
                "Unused": {"type": "string"},
            }},
        });
        let (tools, skipped) = Tools::build(&Catalogue::from_json(&spec), &spec);
        assert!(skipped.is_empty(), "{skipped:#?}");
        let tool = tools.get("pages_plant").unwrap();
        let input = &tool.definition["inputSchema"];
        assert_eq!(
            input["properties"]["tree_id"],
            json!({"type": "string", "description": "The tree."})
        );
        assert_eq!(input["required"], json!(["tree_id", "root"]));
        assert_eq!(input["properties"]["root"], json!({"$ref": "#/$defs/Node"}));
        let defs: BTreeSet<&str> = input["$defs"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(defs, BTreeSet::from(["Leaf", "Node"]));
        assert_eq!(
            input["$defs"]["Node"]["properties"]["children"]["items"],
            json!({"$ref": "#/$defs/Node"})
        );
        assert_refs_resolve(input, input, "pages_plant");
        assert_eq!(
            tool.arguments,
            BTreeSet::from(["dry", "example", "note", "root", "tree_id"].map(String::from))
        );
        // OpenAPI's `example` keyword goes; a property named so, and a
        // default's value, stay.
        assert_eq!(
            input["properties"]["note"],
            json!({"type": ["string", "null"]})
        );
        assert_eq!(
            input["properties"]["example"],
            json!({"type": "boolean", "default": {"example": 1}})
        );
        assert_eq!(tool.definition["title"], "Plant a tree");
        assert_eq!(
            tool.definition["description"],
            "Plant a tree.\n\nChanges data."
        );
    }

    #[test]
    fn an_operation_that_cannot_be_a_tool_is_left_out_with_why() {
        let meta = json!({"mutates": true, "automation": false, "assistant": true,
            "mcp": true, "risk": "low", "records": []});
        let body = |schema: Value| json!({"content": {"application/json": {"schema": schema}}});
        let spec = json!({"paths": {
            "/api/v1/w/{workspace_id}/a/{id}": {"post": {"operationId": "pages.a", "security": [{"bearer": ["pages:write"]}],
                "parameters": [{"name": "id", "in": "path", "required": true, "schema": {}}],
                "requestBody": body(json!({"type": "object", "properties": {"id": {}}})),
                "x-campbooks": meta}},
            "/api/v1/w/{workspace_id}/b": {"post": {"operationId": "pages.b", "security": [{"bearer": ["pages:write"]}],
                "requestBody": body(json!({"type": "array", "items": {}})),
                "x-campbooks": meta}},
            "/api/v1/w/{workspace_id}/c": {"post": {"operationId": "pages.c", "security": [{"bearer": ["pages:write"]}],
                "requestBody": {"content": {"text/plain": {}}},
                "x-campbooks": meta}},
            "/api/v1/w/{workspace_id}/d": {"post": {"operationId": "pages.d", "security": [{"bearer": ["pages:write"]}],
                "parameters": [{"name": "x", "in": "header", "schema": {}}],
                "x-campbooks": meta}},
            "/api/v1/w/{workspace_id}/e": {"post": {"operationId": "pages.e", "security": [{"bearer": ["pages:write"]}],
                "requestBody": body(json!({"$ref": "#/components/schemas/Missing"})),
                "x-campbooks": meta}},
        }});
        let (tools, skipped) = Tools::build(&Catalogue::from_json(&spec), &spec);
        assert!(tools.is_empty());
        let text = skipped.join("\n");
        for expected in [
            "pages.a: the input `id` is named twice",
            "pages.b: its body is not a JSON object",
            "pages.c: its body is not JSON",
            "pages.d: the parameter `x` is in `header`",
            "pages.e: the component `Missing` is not in the document",
        ] {
            assert!(text.contains(expected), "{expected}: {text}");
        }
    }
}
