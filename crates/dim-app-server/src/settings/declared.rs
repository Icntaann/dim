//! Declared sources (settings-service §3–§4): JSON documents checked against
//! the owner's JSON Schema, the `settings` service owners register and use,
//! and the client's `settings.*` management methods.
use super::*;
use rutis::host::CtxHost;
use serde_json::{Value, json};

/// A JSON Schema source an owner registers (§3.1).
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceDeclaration {
    pub source: String,
    pub user_file: String,
    /// Present when the source also has project scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_file: Option<String>,
    /// JSON Schema (draft 2020-12) whose root is `type: object`.
    pub schema: Value,
    /// JSON Pointers to members reachable through `properties`.
    #[serde(default)]
    pub user_only: Vec<String>,
}

/// An owner rule JSON Schema cannot express (settings-service §3.2), as a
/// check of the document after its defaults are filled and the schema
/// passes. The document is the owner's own data, so the reason is static
/// text the client may read.
pub type DocumentCheck = fn(&Value) -> std::result::Result<(), &'static str>;

pub(super) struct Declared {
    declaration: SourceDeclaration,
    validator: jsonschema::Validator,
    check: Option<DocumentCheck>,
}
impl Declared {
    /// Checks a declaration once, where it enters the host. `check` is the
    /// owner's rule beyond the schema; in-process Rust owners register one
    /// when their document has a typed reader, so an accepted write is
    /// always one the reader decodes (#2235 PR 1b).
    pub(super) fn compile(
        declaration: SourceDeclaration,
        check: Option<DocumentCheck>,
    ) -> std::result::Result<Self, String> {
        let error = |error: SettingsError| error.to_string();
        validate_namespace(&declaration.source).map_err(error)?;
        validate_file(&declaration.user_file).map_err(error)?;
        if let Some(file) = &declaration.project_file {
            validate_file(file).map_err(error)?;
        }
        if declaration.schema.get("type") != Some(&json!("object")) {
            return Err("schema root must be `type: object`".into());
        }
        let validator = jsonschema::draft202012::new(&declaration.schema)
            .map_err(|error| format!("schema does not compile: {}", error.masked()))?;
        for pointer in &declaration.user_only {
            if !reachable(&declaration.schema, pointer) {
                return Err(format!(
                    "user-only pointer {pointer} does not name a declared member"
                ));
            }
        }
        let declared = Self {
            declaration,
            validator,
            check,
        };
        declared
            .prepare(json!({}))
            .map_err(|error| format!("default document is invalid: {error}"))?;
        Ok(declared)
    }
    pub(super) fn declaration(&self) -> &SourceDeclaration {
        &self.declaration
    }
    pub(super) fn files(&self) -> (String, Option<String>) {
        (
            self.declaration.user_file.clone(),
            self.declaration.project_file.clone(),
        )
    }
    /// Defaults, then the schema, then the owner's own rule (§3.2).
    fn prepare(&self, mut document: Value) -> std::result::Result<Value, String> {
        if !document.is_object() {
            return Err("document must be an object".into());
        }
        fill(&self.declaration.schema, &mut document);
        if let Some(error) = self.validator.iter_errors(&document).next() {
            return Err(format!("{}: {}", error.instance_path(), error.masked()));
        }
        if let Some(check) = self.check {
            check(&document).map_err(str::to_owned)?;
        }
        Ok(document)
    }
    /// An owner write fails at the first user-only member it changes.
    fn user_only(&self, current: &Value, next: &Value) -> Result<()> {
        match self
            .declaration
            .user_only
            .iter()
            .find(|pointer| current.pointer(pointer) != next.pointer(pointer))
        {
            Some(pointer) => Err(SettingsError::UserOnlyField(pointer.clone())),
            None => Ok(()),
        }
    }
}
impl Format for Declared {
    type Document = Value;
    fn source(&self) -> &str {
        &self.declaration.source
    }
    fn decode(&self, bytes: Option<&[u8]>) -> Result<Value> {
        let document = match bytes {
            Some(bytes) => serde_json::from_slice(bytes)
                .map_err(|_| SettingsError::Invalid("invalid settings document"))?,
            None => json!({}),
        };
        self.prepare(document).map_err(|_| {
            SettingsError::Invalid("persisted settings document does not match its schema")
        })
    }
}
/// The document an agent may read (§1.2): every member reachable through
/// `properties` whose schema has `writeOnly: true` is removed, and the JSON
/// Pointers of those that held a value are returned in schema order.
fn without_write_only(schema: &Value, mut document: Value) -> (Value, Vec<String>) {
    fn hide(schema: &Value, value: &mut Value, at: &str, set: &mut Vec<String>) {
        let (Some(properties), Value::Object(members)) =
            (schema.get("properties").and_then(Value::as_object), value)
        else {
            return;
        };
        for (name, property) in properties {
            let path = format!("{at}/{}", name.replace('~', "~0").replace('/', "~1"));
            if property.get("writeOnly") == Some(&Value::Bool(true)) {
                if members.remove(name).is_some() {
                    set.push(path);
                }
            } else if let Some(member) = members.get_mut(name) {
                hide(property, member, &path, set);
            }
        }
    }
    let mut set = Vec::new();
    hide(schema, &mut document, "", &mut set);
    (document, set)
}

/// Whether `schema`, or a member reachable from it through `properties`, has
/// `writeOnly: true`: an agent may not write a value there (§1.2).
fn holds_write_only(schema: &Value) -> bool {
    schema.get("writeOnly") == Some(&Value::Bool(true))
        || schema
            .get("properties")
            .and_then(Value::as_object)
            .is_some_and(|properties| properties.values().any(holds_write_only))
}

/// Fills missing members that have a `default`, through `properties` only.
fn fill(schema: &Value, value: &mut Value) {
    let (Some(properties), Value::Object(members)) =
        (schema.get("properties").and_then(Value::as_object), value)
    else {
        return;
    };
    for (name, property) in properties {
        if let Some(default) = property.get("default")
            && !members.contains_key(name)
        {
            members.insert(name.clone(), default.clone());
        }
        if let Some(member) = members.get_mut(name) {
            fill(property, member);
        }
    }
}
/// The subschema a JSON Pointer names through `properties`.
fn schema_at<'a>(schema: &'a Value, pointer: &str) -> Option<&'a Value> {
    let tokens = pointer.strip_prefix('/')?;
    tokens.split('/').try_fold(schema, |schema, token| {
        schema
            .get("properties")?
            .get(token.replace("~1", "/").replace("~0", "~"))
    })
}
/// Whether an RFC 6901 pointer names an object member through `properties`.
fn reachable(schema: &Value, pointer: &str) -> bool {
    schema_at(schema, pointer).is_some()
}

impl SettingsEngine {
    fn declared(&self, source: &str, scope: SettingsScope) -> Result<(Arc<Declared>, FilePath)> {
        let declared = self
            .sources
            .get(source)
            .and_then(|registered| match &registered.value.kind {
                Kind::Declared(declared) => Some(declared.clone()),
                Kind::Rust(_) => None,
            })
            .ok_or(SettingsError::UnknownSource)?;
        if let SettingsScope::Project(root) = scope {
            if declared.declaration.project_file.is_none() {
                return Err(SettingsError::InvalidScope("source has no project scope"));
            }
            if self.project_path(root).is_err() {
                return Err(SettingsError::InvalidScope("unauthorized project"));
            }
        }
        let path = self.locate(
            &declared.declaration.user_file,
            declared.declaration.project_file.as_deref(),
            scope,
        )?;
        Ok((declared, path))
    }
    /// The same lookup for a source id: an id that names another row's
    /// registration is invalid, so an owner cannot reach a document it did not
    /// register.
    fn declared_of(
        &self,
        id: &SourceId,
        scope: SettingsScope,
    ) -> Result<(Arc<Declared>, FilePath)> {
        let registered = self
            .sources
            .get(&id.source)
            .ok_or(SettingsError::UnknownSource)?;
        if registered.value.owner != id.instance {
            return Err(SettingsError::InvalidSource);
        }
        self.declared(&id.source, scope)
    }
    /// A client's draft read of a declared source; a missing file is the
    /// default document.
    async fn read_user(
        &self,
        source: &str,
        scope: SettingsScope,
        cancel: &CancellationToken,
    ) -> Result<SettingsSnapshot<Value>> {
        self.check_open(cancel)?;
        let (declared, path) = self.declared(source, scope)?;
        self.read_source(declared, path, scope, cancel).await
    }
    /// A client's draft replace of a declared source if `expected` is its
    /// current revision, returning the stored document (with defaults).
    async fn replace_user(
        self: &Arc<Self>,
        source: &str,
        scope: SettingsScope,
        expected: &str,
        document: Value,
        cancel: &CancellationToken,
    ) -> Result<SettingsSnapshot<Value>> {
        self.check_open(cancel)?;
        let (declared, path) = self.declared(source, scope)?;
        let document = declared
            .prepare(document)
            .map_err(SettingsError::Document)?;
        self.replace(
            declared,
            path,
            scope,
            expected,
            document,
            |_, _| Ok(()),
            cancel,
        )
        .await
    }
    /// An owner's change of a declared source: the callback states
    /// `current → next`, Settings fills defaults and checks the schema on each
    /// attempt, and a write that lost the document's revision re-reads and runs
    /// the callback again. User-only members stay the user's on this path.
    async fn change_declared(
        self: &Arc<Self>,
        source: &str,
        scope: SettingsScope,
        change: Arc<dyn DocumentChange>,
        cancel: &CancellationToken,
    ) -> Result<SettingsSnapshot<Value>> {
        self.check_open(cancel)?;
        let (declared, path) = self.declared(source, scope)?;
        self.change_declared_at(declared, path, scope, change, cancel)
            .await
    }
    async fn change_declared_at(
        self: &Arc<Self>,
        declared: Arc<Declared>,
        path: FilePath,
        scope: SettingsScope,
        change: Arc<dyn DocumentChange>,
        cancel: &CancellationToken,
    ) -> Result<SettingsSnapshot<Value>> {
        let mut attempts = 0;
        loop {
            let current = self
                .read_source(declared.clone(), path.clone(), scope, cancel)
                .await?;
            let next =
                change
                    .apply(&current.document)
                    .map_err(|rejection| SettingsError::Rejected {
                        reason: rejection.code,
                        message: rejection.message,
                    })?;
            let next = declared.prepare(next).map_err(SettingsError::Document)?;
            let rules = declared.clone();
            let written = self
                .replace(
                    declared.clone(),
                    path.clone(),
                    scope,
                    &current.revision,
                    next,
                    move |current, next| rules.user_only(current, next),
                    cancel,
                )
                .await;
            match written {
                Err(SettingsError::Conflict) if attempts < CHANGE_ATTEMPTS => attempts += 1,
                written => return written,
            }
        }
    }
    /// The document an agent may read: every `writeOnly` member is hidden and
    /// its pointer listed.
    pub async fn agent_read(
        &self,
        caller: &Ctx,
        request: ReadUser,
    ) -> std::result::Result<AgentDocument, SettingsFaceError> {
        let cancel = caller.cancellation_token().child_token();
        let _cancel = cancel.clone().drop_guard();
        Ok(self
            .0
            .agent_read(&request.source, request.scope, &cancel)
            .await?)
    }

    /// Sets one member as an agent: user-only and `writeOnly` members are
    /// refused, and the answer is the document as `agent_read` returns it.
    pub async fn agent_set(
        &self,
        caller: &Ctx,
        request: AgentSet,
    ) -> std::result::Result<AgentDocument, SettingsFaceError> {
        let cancel = caller.cancellation_token().child_token();
        let _cancel = cancel.clone().drop_guard();
        Ok(self
            .0
            .agent_set(
                &request.source,
                request.scope,
                request.pointer,
                request.value,
                &cancel,
            )
            .await?)
    }

    /// The declared sources the row `instance` registered and still holds,
    /// each with the id it reads and changes by. Without `instance`, every
    /// declared source of this process.
    pub fn declared_sources(&self, request: DeclaredSources) -> Vec<DeclaredSource> {
        self.0.declared_sources(request.instance.as_deref())
    }

    /// Admits `cwd` as a project root: opens the directory, records the root
    /// number and announces the authorization once. The same `cwd` answers the
    /// same number.
    pub async fn authorize_project(
        &self,
        caller: &Ctx,
        request: AuthorizeProject,
    ) -> std::result::Result<usize, SettingsFaceError> {
        let cancel = caller.cancellation_token().child_token();
        let _cancel = cancel.clone().drop_guard();
        Ok(self.0.authorize_project(request.cwd, &cancel).await?)
    }

    /// The authorized projects of this process generation, each with the number
    /// its scopes carry. The table only grows; a reload rebuilds it from the
    /// admissions.
    pub fn authorized_projects(&self) -> Vec<ProjectAuthorized> {
        authorized_projects(self)
    }
}
