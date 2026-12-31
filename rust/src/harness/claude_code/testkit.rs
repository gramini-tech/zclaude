//! A stand-in for Claude Code and the launch of it, for tests.

#![cfg(unix)]
#![allow(clippy::must_use_candidate, clippy::missing_panics_doc)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use super::transcript::slug_of;
use super::uuid_of;

/// Speaks the protocol as Claude Code does, and keeps its record: a reply that calls a tool, the
/// permission for it, the result, the end. Started without an earlier record it dies on "die". On
/// "early" its record has the last words before it says them. On "helped" its turn ends while a
/// subagent and a server of its go on, and the subagent's answer comes in a turn of its own.
const FAKE: &str = r#"#!/bin/bash
record=RECORD
put() { printf '%s\n' "$1" >>"$record"; printf '%s\n' "$1"; }
echo "$*" >>ARGS
printf %s "$CDECK_SEAT" >SEAT
while IFS= read -r line; do
  case $line in
    *'"type":"user"'*)
      uuid=${line#*'"uuid":"'}; uuid=${uuid%%\"*}
      printf '%s\n' "$line" >>HEARD
      [[ $line == *'"text":"die"'* ]] && { echo "Not logged in" >&2; exit 1; }
      printf '{"type":"user","uuid":"%s","message":{"content":[{"type":"text","text":"x"}]}}\n' "$uuid" >>"$record"
      printf '{"type":"attachment","uuid":"x"}\n' >>"$record"
      if [[ $line == *'"text":"helped"'* ]]; then
        jobs='{"type":"system","subtype":"background_tasks_changed","tasks":['
        server='{"task_id":"b","task_type":"local_bash"}'
        printf '%s{"task_id":"a","task_type":"local_agent"},%s]}\n' "$jobs" "$server"
        put '{"type":"assistant","uuid":"h1","parent_tool_use_id":null,"requestId":"q","message":{"id":"n1","stop_reason":"end_turn","content":[{"type":"text","text":"it is at work"}]}}'
        echo "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"user_message_uuids\":[\"$uuid\"]}"
        sleep 0.3
        printf '%s%s]}\n' "$jobs" "$server"
        echo '{"type":"user","uuid":"h3","origin":{"kind":"task-notification"},"message":{"content":"<task-notification>done</task-notification>"}}' >>"$record"
        put '{"type":"assistant","uuid":"h2","parent_tool_use_id":null,"requestId":"r","message":{"id":"n2","stop_reason":"end_turn","content":[{"type":"text","text":"plum"}]}}'
        echo '{"type":"result","subtype":"success","is_error":false,"origin":{"kind":"task-notification","producer":"session-task"},"queued_turn_count":0}'
        continue
      fi
      put '{"type":"assistant","uuid":"a1","parent_tool_use_id":null,"requestId":"q","message":{"id":"m1","stop_reason":"tool_use","content":[{"type":"tool_use","id":"c1","name":"Bash","input":{"command":"ls"}}]}}'
      [[ $line == *'"text":"hang"'* ]] && continue
      [[ $line == *'"text":"early"'* ]] && early=1
      echo '{"type":"control_request","request_id":"p1","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"}}}';;
    *'"behavior":"allow"'*)
      last='{"type":"assistant","uuid":"a3","parent_tool_use_id":null,"requestId":"r","message":{"id":"m2","stop_reason":"end_turn","content":[{"type":"text","text":"one file"}]}}'
      if [[ $early ]]; then
        two='{"type":"user","uuid":"a2","parent_tool_use_id":null,"message":{"content":[{"type":"tool_result","tool_use_id":"c1","content":"a.txt","is_error":false}]}}'
        printf '%s\n' "$two" "$last" >>"$record"
        printf '%s\n' "$two" "$last"
      else
        put '{"type":"user","uuid":"a2","parent_tool_use_id":null,"message":{"content":[{"type":"tool_result","tool_use_id":"c1","content":"a.txt","is_error":false}]}}'
      fi
      echo "{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"user_message_uuids\":[\"$uuid\"]}";;
    *'"request_id":"set.'*)
      printf '%s\n' "$line" >>SETTINGS
      [[ $line == *bypassPermissions* ]] && echo '{"type":"control_response","response":{"subtype":"error","request_id":"set.mode.bypass","error":"not here"}}';;
    *'"subtype":"interrupt"'*)
      echo "{\"type\":\"result\",\"subtype\":\"error_during_execution\",\"is_error\":true,\"user_message_uuids\":[\"$uuid\"]}";;
  esac
done
"#;

/// The program at `<dir>/fake`, for a session of ours in `cwd` by a person whose home is `dir`.
/// What it was started with is in `<dir>/args`, the prompts it got in
/// `<dir>/heard`, where it calls us is in `<dir>/seat`, and what it was told to set in `<dir>/set`: every mode but to bypass.
pub fn program(dir: &Path, cwd: &Path, session: &str) -> PathBuf {
    let records = dir
        .join(".claude/projects")
        .join(slug_of(&cwd.to_string_lossy()));
    std::fs::create_dir_all(&records).unwrap();
    let record = records.join(format!("{}.jsonl", uuid_of(session)));
    let script = FAKE
        .replace("RECORD", &record.to_string_lossy())
        .replace("ARGS", &dir.join("args").to_string_lossy())
        .replace("HEARD", &dir.join("heard").to_string_lossy())
        .replace(">SEAT", &format!(">'{}'", dir.join("seat").display()))
        .replace("SETTINGS", &dir.join("set").to_string_lossy());
    let program = dir.join("fake");
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    program
}
