//! `press_keys`: sends keys to the running command as raw bytes through the client's
//! `WriteToLongRunningShellCommand` action.

use api::message::tool_call::Tool as Action;
use api::message::tool_call::write_to_long_running_shell_command::mode;
use serde_json::{Map, Value, json};
use warp_multi_agent_api as api;

use super::{CliTool, write};
use crate::tools::{non_empty_strings, only_arguments};

pub(super) const TOOL: CliTool = CliTool {
    name: "press_keys",
    declared_as: api::ToolType::WriteToLongRunningShellCommand,
    description: "Presses keys in the running command, in order. Each item of `keys` is a key \
name or literal text. The key names, in any case: enter, tab, esc, space, backspace, delete, up, \
down, left, right, home, end, pageup, pagedown, and ctrl-a to ctrl-z. Any other item is typed as \
it is; to type a word that is also a key name, use `write_text`. The arrow keys send the sequences \
of the normal cursor mode, which a program that switched to application cursor mode may not \
accept. The result shows the command's output a moment after the keys.",
    parameters,
    parse,
};

/// The most items one call sends.
const MAX_KEYS: usize = 64;

/// The bytes of each key name, the names in lowercase.
const KEYS: [(&str, &[u8]); 14] = [
    ("enter", b"\r"),
    ("tab", b"\t"),
    ("esc", b"\x1b"),
    ("space", b" "),
    ("backspace", b"\x7f"),
    ("delete", b"\x1b[3~"),
    ("up", b"\x1b[A"),
    ("down", b"\x1b[B"),
    ("right", b"\x1b[C"),
    ("left", b"\x1b[D"),
    ("home", b"\x1b[H"),
    ("end", b"\x1b[F"),
    ("pageup", b"\x1b[5~"),
    ("pagedown", b"\x1b[6~"),
];

fn parameters() -> Value {
    json!({
        "type": "object",
        "properties": {
            "keys": {
                "type": "array",
                "items": { "type": "string" },
                "minItems": 1,
                "maxItems": MAX_KEYS,
                "description": "The keys to press, in order: key names such as `enter`, `up` or \
                                `ctrl-c`, or literal text."
            }
        },
        "required": ["keys"]
    })
}

fn parse(arguments: &Map<String, Value>, command_id: &str) -> Result<Action, String> {
    only_arguments(arguments, &["keys"])?;
    let keys = non_empty_strings(arguments, "keys")?;
    if keys.len() > MAX_KEYS {
        return Err(format!(
            "`keys` holds {} items, more than {MAX_KEYS}",
            keys.len()
        ));
    }
    let input = keys.iter().flat_map(|key| key_bytes(key)).collect();
    Ok(write::write(input, mode::Mode::Raw(()), command_id))
}

/// The bytes `key` sends: those of the key it names, or its own text.
fn key_bytes(key: &str) -> Vec<u8> {
    let name = key.to_ascii_lowercase();
    if let Some((_, bytes)) = KEYS.iter().find(|(known, _)| *known == name) {
        return bytes.to_vec();
    }
    match name.strip_prefix("ctrl-").map(str::as_bytes) {
        Some([letter @ b'a'..=b'z']) => vec![letter - b'a' + 1],
        Some(_) | None => key.as_bytes().to_vec(),
    }
}
