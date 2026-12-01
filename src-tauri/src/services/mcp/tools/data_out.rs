//! The Full-access tools (TahapMCP-10): what sends data out of Rezure or
//! touches a secret — export and import, passwords, a support ticket, and
//! Rezure's settings. Level 3 only, never offered below it.

use serde_json::{json, Map, Value};

use super::destructive::{database_schema, role_schema};
use super::{
    block_on, object, optional_bool, optional_string, string_arg, to_value, Call, JobKind, ToolDef,
};
use crate::config::device;
use crate::services::mcp::access::ToolMeta;
use crate::services::settings::{self, SettingsPatch};
use crate::services::support::{self, SubmitTicketPayload};
use crate::services::{connections, database, postgres_roles};
use crate::utils::error::AppError;

pub const EXPORT_DATABASE: ToolDef = ToolDef {
    name: "export_database",
    title: "Export a database",
    description: "Dumps a database to a file in Rezure's dumps folder (.sql, or .bak for SQL \
                  Server LocalDB) and answers with its path. Takes a while for a big one: \
                  answers with a jobId to follow (get_job) or stop (cancel_job), leaving no half \
                  file behind.",
    meta: ToolMeta::data_out(),
    job: JobKind::Cancellable,
    input_schema: database_schema,
    run: export_database,
    summary: None,
};

fn export_database(call: &Call<'_>) -> Result<Value, AppError> {
    let name = string_arg(call, "database")?;
    let file = database::export(call.ctx, name, call.actor.clone())?;
    Ok(json!({ "database": name, "file": file.display().to_string() }))
}

pub const IMPORT_SQL: ToolDef = ToolDef {
    name: "import_sql",
    title: "Import a dump",
    description: "Loads a dump file the user named (.sql, or .bak for SQL Server LocalDB) into a \
                  database on the server the Databases page points at, creating it if need be. \
                  What's in the file can overwrite tables of the same name.",
    meta: ToolMeta::data_out().marked_destructive(),
    job: JobKind::Long,
    input_schema: import_schema,
    run: import_sql,
    summary: None,
};

fn import_schema() -> Value {
    object(
        json!({
            "database": { "type": "string" },
            "file": { "type": "string", "description": "The absolute path of the .sql (or .bak) file." }
        }),
        &["database", "file"],
    )
}

fn import_sql(call: &Call<'_>) -> Result<Value, AppError> {
    let name = string_arg(call, "database")?;
    let file = string_arg(call, "file")?;
    database::import(
        call.ctx,
        name,
        std::path::Path::new(file),
        call.actor.clone(),
    )?;
    Ok(json!({ "database": name, "imported": file }))
}

pub const SET_DB_CONNECTION_PASSWORD: ToolDef = ToolDef {
    name: "set_db_connection_password",
    title: "Set a connection's password",
    description: "Sets the password Rezure signs in to a saved connection with: kept for this \
                  session, and saved in Windows Credential Manager when save is true. Passwords \
                  are never read back.",
    meta: ToolMeta::data_out().marked_destructive(),
    job: JobKind::Quick,
    input_schema: connection_password_schema,
    run: set_db_connection_password,
    summary: None,
};

fn connection_password_schema() -> Value {
    object(
        json!({
            "connection": { "type": "string", "description": "A saved connection's id or name." },
            "password": { "type": "string" },
            "save": { "type": "boolean", "default": false, "description": "Save it in Windows Credential Manager." }
        }),
        &["connection", "password"],
    )
}

fn set_db_connection_password(call: &Call<'_>) -> Result<Value, AppError> {
    let connection = connections::resolve(string_arg(call, "connection")?)?;
    let password = raw_string(call, "password")?;
    let save = optional_bool(call, "save")?.unwrap_or(false);
    let left = connections::set_connection_password(
        call.ctx,
        &connection.id,
        password,
        save,
        call.actor.clone(),
    )?;
    Ok(json!({ "connection": connection.id, "saved": save, "connections": to_value(left)? }))
}

pub const SET_POSTGRES_ROLE_PASSWORD: ToolDef = ToolDef {
    name: "set_postgres_role_password",
    title: "Set a PostgreSQL user's password",
    description: "Sets (or, with password null, removes) a role's password on Rezure's \
                  PostgreSQL.",
    meta: ToolMeta::data_out().marked_destructive(),
    job: JobKind::Quick,
    input_schema: role_password_schema,
    run: set_postgres_role_password,
    summary: None,
};

fn role_password_schema() -> Value {
    let mut schema = role_schema();
    schema["properties"]["password"] = json!({ "type": ["string", "null"] });
    schema
}

fn set_postgres_role_password(call: &Call<'_>) -> Result<Value, AppError> {
    let role = string_arg(call, "role")?;
    let password = match call.args.get("password") {
        None | Some(Value::Null) => None,
        Some(_) => Some(raw_string(call, "password")?),
    };
    postgres_roles::set_role_password(call.ctx, role, password, call.actor.clone())?;
    Ok(json!({ "role": role, "hasPassword": password.is_some() }))
}

/// A text argument as given, spaces and all — a password isn't trimmed.
fn raw_string<'a>(call: &'a Call<'_>, name: &str) -> Result<&'a str, AppError> {
    call.args
        .get(name)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| AppError::InvalidArgument {
            name: name.to_string(),
            reason: "required, as text".to_string(),
        })
}

pub const SUBMIT_TICKET: ToolDef = ToolDef {
    name: "submit_ticket",
    title: "Send a support ticket",
    description: "Sends a support ticket to Rezure's maintainers: category, title, description, \
                  optionally Rezure's system info and a log excerpt. No file attachments from \
                  here. Ask the user before sending, and don't put secrets in it.",
    meta: ToolMeta::data_out().open_world(),
    job: JobKind::Long,
    input_schema: ticket_schema,
    run: submit_ticket,
    summary: None,
};

fn ticket_schema() -> Value {
    object(
        json!({
            "category": { "type": "string", "description": "bug, question, feature..." },
            "title": { "type": "string" },
            "description": { "type": "string" },
            "include_system_info": { "type": "boolean", "default": true },
            "log_text": { "type": "string", "description": "A log excerpt (read_log)." }
        }),
        &["category", "title", "description"],
    )
}

fn submit_ticket(call: &Call<'_>) -> Result<Value, AppError> {
    let payload = SubmitTicketPayload {
        client_ticket_id: uuid::Uuid::new_v4().to_string(),
        category: string_arg(call, "category")?.to_string(),
        title: string_arg(call, "title")?.to_string(),
        description: string_arg(call, "description")?.to_string(),
        // A path to any file on the user's disk: not a door an AI app gets.
        attachment_paths: Vec::new(),
        include_system_info: optional_bool(call, "include_system_info")?.unwrap_or(true),
        log_text: optional_string(call, "log_text")?.map(str::to_string),
    };
    let ticket = payload.client_ticket_id.clone();
    block_on(support::submit(
        call.ctx,
        payload,
        &device::load(),
        env!("CARGO_PKG_VERSION"),
        call.actor.clone(),
    ))??;
    Ok(json!({ "sent": true, "ticket": ticket }))
}

pub const UPDATE_SETTINGS: ToolDef = ToolDef {
    name: "update_settings",
    title: "Change Rezure's settings",
    description: "Changes Rezure's settings (camelCase keys): defaultPort, startWithWindows, \
                  keepInTrayOnClose, notifyOnCrash, autoWriteHosts, appearance, decorations, \
                  codeEditor. The MCP access level and usage sharing can only be changed by the \
                  user in Rezure. Answers with the settings after.",
    meta: ToolMeta::data_out(),
    job: JobKind::Quick,
    input_schema: settings_schema,
    run: update_settings,
    summary: None,
};

fn settings_schema() -> Value {
    object(
        json!({ "settings": { "type": "object", "description": "Only the settings to change." } }),
        &["settings"],
    )
}

fn update_settings(call: &Call<'_>) -> Result<Value, AppError> {
    let given: Map<String, Value> = match call.args.get("settings") {
        Some(Value::Object(fields)) if !fields.is_empty() => fields.clone(),
        _ => {
            return Err(AppError::InvalidArgument {
                name: "settings".to_string(),
                reason: "required, an object with the settings to change".to_string(),
            })
        }
    };
    let patch: SettingsPatch =
        serde_json::from_value(Value::Object(given.clone())).map_err(|err| {
            AppError::InvalidArgument {
                name: "settings".to_string(),
                reason: err.to_string(),
            }
        })?;
    // A key the patch doesn't know would be dropped without a word.
    let known = patch.fields();
    let unknown: Vec<&String> = given
        .keys()
        .filter(|key| !known.contains(&key.as_str()))
        .collect();
    if !unknown.is_empty() {
        return Err(AppError::InvalidArgument {
            name: "settings".to_string(),
            reason: format!(
                "unknown or empty setting(s): {}",
                unknown
                    .iter()
                    .map(|key| key.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        });
    }
    to_value(settings::update(call.ctx, patch, call.actor.clone())?)
}

/// Everything here, for the registry's tests.
pub const TOOLS: &[ToolDef] = &[
    EXPORT_DATABASE,
    IMPORT_SQL,
    SET_DB_CONNECTION_PASSWORD,
    SET_POSTGRES_ROLE_PASSWORD,
    SUBMIT_TICKET,
    UPDATE_SETTINGS,
];
