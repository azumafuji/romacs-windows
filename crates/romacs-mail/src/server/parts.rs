//! Show a message or extract content to files for Lisp to open.

use super::{Client, req_i64};
use crate::db::show::{extract_message_html, extract_message_part, show_message, show_thread};
use crate::mime::HtmlPrivacyPolicy;
use crate::model::MailError;
use serde_json::{Value, json};

pub(super) fn show(params: &Value, client: &Client) -> Result<Value, MailError> {
    let tmp_dir = &client.shared.paths.tmp_dir;
    let messages =
        client.with_reader(|conn| match params.get("message").and_then(Value::as_i64) {
            Some(id) => show_message(conn, id, tmp_dir),
            None => show_thread(conn, req_i64(params, "thread")?, tmp_dir),
        })?;
    Ok(json!({ "messages": messages }))
}

pub(super) fn part(params: &Value, client: &Client) -> Result<Value, MailError> {
    let message_id = req_i64(params, "message")?;
    let part_no = usize::try_from(req_i64(params, "part")?)
        .map_err(|_| MailError::Invalid("part must be a positive integer".into()))?;
    let path = client.with_reader(|conn| {
        extract_message_part(conn, message_id, part_no, &client.shared.paths.tmp_dir)
    })?;
    Ok(json!({ "path": path.to_string_lossy() }))
}

pub(super) fn html(params: &Value, client: &Client) -> Result<Value, MailError> {
    let message_id = req_i64(params, "message")?;
    let policy = html_policy(params)?;
    let tmp_dir = std::path::absolute(&client.shared.paths.tmp_dir)?;
    let path =
        client.with_reader(|conn| extract_message_html(conn, message_id, policy, &tmp_dir))?;
    Ok(json!({ "path": path.to_string_lossy(), "tmp_dir": tmp_dir.to_string_lossy() }))
}

/// The policy `params` ask for, each flag absent or null at its default.
fn html_policy(params: &Value) -> Result<HtmlPrivacyPolicy, MailError> {
    let default = HtmlPrivacyPolicy::default();
    Ok(HtmlPrivacyPolicy {
        allow_scripts: opt_bool(params, "allow_scripts", default.allow_scripts)?,
        allow_remote_media: opt_bool(params, "allow_remote_media", default.allow_remote_media)?,
        block_forms: opt_bool(params, "block_forms", default.block_forms)?,
    })
}

fn opt_bool(params: &Value, key: &str, default: bool) -> Result<bool, MailError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => Err(MailError::Invalid(format!(
            "parameter '{key}' must be a boolean"
        ))),
    }
}
