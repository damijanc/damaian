use super::*;

/// Recognizes any of the native tools above by name and extracts a
/// [`ToolAction`] from its arguments. Returns `None` for an unrecognized
/// tool name or malformed/empty arguments — the caller treats that the same
/// as the model not having requested a tool at all, matching the existing
/// (and equally permissive) behavior of `command_request_from_tool_call`.
pub(super) fn tool_action_from_call(call: &ToolCall) -> Result<Option<ToolAction>> {
    match call.name.as_str() {
        "run_command" => Ok(command_request_from_tool_call(call).map(ToolAction::Command)),
        "propose_patch" => Ok(generated_edit_from_tool_call(call)?.map(ToolAction::ProposePatch)),
        "propose_plan" => {
            let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
            else {
                return Ok(None);
            };
            let Some(entries) = arguments.get("steps").and_then(|value| value.as_array()) else {
                return Ok(None);
            };
            let steps: Vec<ProposedStep> = entries
                .iter()
                .filter_map(|entry| {
                    let title = entry
                        .get("title")
                        .and_then(|value| value.as_str())
                        .map(str::trim)
                        .filter(|value| !value.is_empty())?;
                    // A check is optional, and a proposed check authorises
                    // nothing on its own (spec 105 §2). It only becomes
                    // authoritative once the user approves the plan. A check
                    // without a command is not a check, so it is dropped the
                    // same way a step with no title is.
                    let check = entry
                        .get("check")
                        .and_then(|value| planned_check_from_json(value, true));
                    // A build check (spec 109 D10) has the same shape and is
                    // feedback only, so it is never required.
                    let build = entry
                        .get("build")
                        .and_then(|value| planned_check_from_json(value, false));
                    Some(ProposedStep {
                        title: title.to_string(),
                        detail: entry
                            .get("detail")
                            .and_then(|value| value.as_str())
                            .map(str::trim)
                            .filter(|value| !value.is_empty())
                            .map(str::to_string),
                        check,
                        build,
                    })
                })
                .collect();
            // A plan of one step is not a plan (§5.1). Decoding it to `None`
            // rather than accepting it keeps the ceremony out of trivial turns
            // at the one place that decides.
            if steps.len() < 2 {
                return Ok(None);
            }
            Ok(Some(ToolAction::ProposePlan(steps)))
        }
        "complete_step" => Ok(Some(ToolAction::CompleteStep)),
        // A malformed or out-of-bounds question is an error naming what was
        // wrong, never `None`: the model must learn the bound it broke rather
        // than read "undecodable" and guess (spec 50 §5.1).
        "ask_user" => {
            let input: AskUserInput = serde_json::from_str(&call.arguments_json)
                .map_err(|error| ClientError::InvalidInput(error.to_string()))?;
            input.validate().map_err(ClientError::InvalidInput)?;
            Ok(Some(ToolAction::AskUser(input)))
        }
        // The URL is not parsed here: an unparsable one is a refused *call* the
        // model sees, with the reason, not a call that silently disappears
        // (spec 51 §5.3, context.md §5).
        "fetch_url" => {
            let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
            else {
                return Err(ClientError::InvalidInput(
                    "fetch_url arguments must be a JSON object".to_string(),
                ));
            };
            let Some(url) = string_argument(&arguments, "url") else {
                return Err(ClientError::InvalidInput(
                    "fetch_url requires a non-empty url".to_string(),
                ));
            };
            Ok(Some(ToolAction::FetchUrl { url }))
        }
        // The count is one to five (spec 126 requirement 10); an out-of-bounds
        // or malformed argument names the bound, as `ask_user` does.
        "read_terminal" => ReadTerminalInput::from_json(&call.arguments_json)
            .map(|input| Some(ToolAction::TerminalRead(input)))
            .map_err(ClientError::InvalidInput),
        // Malformed or out-of-bounds arguments are an error naming the bound,
        // so the model learns it rather than reading "undecodable" (as for
        // `ask_user`). Nothing is redacted here: the dispatcher redacts every
        // text before it is stored or shown.
        "propose_pull_request" => {
            let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
            else {
                return Err(ClientError::InvalidInput(
                    "propose_pull_request arguments must be a JSON object".to_string(),
                ));
            };
            pull_request_proposal_input(&arguments)
                .map(|input| Some(ToolAction::ProposePullRequest(input)))
                .map_err(ClientError::InvalidInput)
        }
        "propose_memory" => {
            let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
            else {
                return Ok(None);
            };
            let Some(statement) = string_argument(&arguments, "statement") else {
                return Err(ClientError::InvalidInput(
                    "propose_memory requires a non-empty statement".to_string(),
                ));
            };
            let category = match string_argument(&arguments, "category").as_deref() {
                Some("preference") => MemoryCategory::Preference,
                Some("decision") => MemoryCategory::Decision,
                Some("convention") => MemoryCategory::Convention,
                Some("environment") => MemoryCategory::Environment,
                Some("command") => MemoryCategory::Command,
                Some("fact") => MemoryCategory::Fact,
                Some(other) => {
                    return Err(ClientError::InvalidInput(format!(
                        "propose_memory: unknown category {other}"
                    )));
                }
                None => {
                    return Err(ClientError::InvalidInput(
                        "propose_memory requires a category".to_string(),
                    ));
                }
            };
            let scope = match string_argument(&arguments, "scope").as_deref() {
                Some("session") => Some(MemoryScope::Session),
                Some("project") => Some(MemoryScope::Project),
                Some("user") => Some(MemoryScope::User),
                Some(other) => {
                    return Err(ClientError::InvalidInput(format!(
                        "propose_memory: unknown scope {other}"
                    )));
                }
                None => None,
            };
            Ok(Some(ToolAction::ProposeMemory {
                statement,
                category,
                scope,
                source: string_argument(&arguments, "source"),
                evidence_path: string_argument(&arguments, "evidence_path"),
            }))
        }
        "save_code_note" => SaveCodeNoteInput::from_json(&call.arguments_json)
            .map(|input| Some(ToolAction::SaveCodeNote(input)))
            .map_err(ClientError::InvalidInput),
        "open_code_note" => OpenCodeNoteInput::from_json(&call.arguments_json)
            .map(|input| Some(ToolAction::OpenCodeNote(input)))
            .map_err(ClientError::InvalidInput),
        "save_memory" => SaveMemoryInput::from_json(&call.arguments_json)
            .map(|input| Some(ToolAction::SaveMemory(input)))
            .map_err(ClientError::InvalidInput),
        "open_memory" => OpenMemoryInput::from_json(&call.arguments_json)
            .map(|input| Some(ToolAction::OpenMemory(input)))
            .map_err(ClientError::InvalidInput),
        "propose_setup" => ProposeSetupInput::from_json(&call.arguments_json)
            .map(|input| Some(ToolAction::ProposeSetup(input)))
            .map_err(ClientError::InvalidInput),
        "select_tests" => SelectTestsInput::from_json(&call.arguments_json)
            .map(|input| Some(ToolAction::SelectTests(input)))
            .map_err(ClientError::InvalidInput),
        // Empty notes are a model error worth naming, like a malformed
        // question: an empty append records nothing, and silently accepting it
        // would waste a round (spec 65 §5.1).
        "turn_notes" => {
            let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
            else {
                return Ok(None);
            };
            let Some(text) = arguments
                .get("text")
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
            else {
                return Err(ClientError::InvalidInput(
                    "turn_notes requires non-empty text".to_string(),
                ));
            };
            let replace = arguments
                .get("replace")
                .and_then(|value| value.as_bool())
                .unwrap_or(false);
            Ok(Some(ToolAction::TurnNotes {
                text: text.to_string(),
                replace,
            }))
        }
        "read_file" => {
            let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
            else {
                return Ok(None);
            };
            let Some(path) = arguments
                .get("path")
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
            else {
                return Ok(None);
            };
            let start_line = arguments
                .get("start_line")
                .and_then(|value| value.as_u64())
                .map(|value| value as usize);
            let end_line = arguments
                .get("end_line")
                .and_then(|value| value.as_u64())
                .map(|value| value as usize);
            let range = match (start_line, end_line) {
                (Some(start), Some(end)) => Some(LineRange { start, end }),
                _ => None,
            };
            Ok(Some(ToolAction::ReadFile {
                path: path.to_string(),
                range,
                worktree: string_argument(&arguments, "worktree"),
            }))
        }
        "list_directory" => {
            let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
            else {
                return Ok(None);
            };
            let dir = arguments
                .get("dir")
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            let depth = arguments
                .get("depth")
                .and_then(|value| value.as_u64())
                .map(|value| value as usize);
            Ok(Some(ToolAction::ListDirectory {
                dir,
                depth,
                worktree: string_argument(&arguments, "worktree"),
            }))
        }
        "search_content" => {
            let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
            else {
                return Ok(None);
            };
            let Some(pattern) = arguments
                .get("pattern")
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
            else {
                return Ok(None);
            };
            let path_glob = arguments
                .get("path_glob")
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            let max_matches = arguments
                .get("max_matches")
                .and_then(|value| value.as_u64())
                .map(|value| value as usize);
            Ok(Some(ToolAction::SearchContent {
                pattern: pattern.to_string(),
                path_glob,
                max_matches,
                worktree: string_argument(&arguments, "worktree"),
            }))
        }
        "edit_file" => {
            let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
            else {
                return Ok(None);
            };
            let Some(summary) = arguments
                .get("summary")
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
            else {
                return Ok(None);
            };
            let Some(entries) = arguments.get("edits").and_then(|value| value.as_array()) else {
                return Ok(None);
            };
            let edits: Vec<RegionEdit> = entries
                .iter()
                .filter_map(|entry| {
                    let path = entry
                        .get("path")
                        .and_then(|value| value.as_str())
                        .map(str::trim)
                        .filter(|value| !value.is_empty())?;
                    let old_text = entry.get("old_text").and_then(|value| value.as_str())?;
                    let new_text = entry.get("new_text").and_then(|value| value.as_str())?;
                    Some(RegionEdit {
                        path: path.to_string(),
                        old_text: old_text.to_string(),
                        new_text: new_text.to_string(),
                    })
                })
                .collect();
            if edits.is_empty() {
                return Ok(None);
            }
            Ok(Some(ToolAction::EditFile {
                summary: summary.to_string(),
                edits,
            }))
        }
        "search_codebase" => {
            let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
            else {
                return Ok(None);
            };
            let Some(query) = arguments
                .get("query")
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
            else {
                return Ok(None);
            };
            let query = query.to_string();
            if query.is_empty() {
                return Ok(None);
            }
            let semantic =
                arguments.get("mode").and_then(|value| value.as_str()) == Some("semantic");
            let limit = arguments
                .get("limit")
                .and_then(|value| value.as_u64())
                .map(|value| value as usize)
                .filter(|value| *value > 0)
                .unwrap_or(8)
                .min(20);
            Ok(Some(ToolAction::SearchCodebase {
                query,
                semantic,
                limit,
            }))
        }
        // Both stay as lenient as they always were: malformed arguments read
        // the session's checkout rather than refusing the call.
        "read_git_status" => {
            let arguments = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
                .unwrap_or(serde_json::Value::Null);
            Ok(Some(ToolAction::ReadGitStatus {
                worktree: string_argument(&arguments, "worktree"),
            }))
        }
        "read_git_diff" => {
            let arguments = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
                .unwrap_or(serde_json::Value::Null);
            let flag = |key: &str| {
                arguments
                    .get(key)
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false)
            };
            let paths = arguments
                .get("paths")
                .and_then(|value| value.as_array())
                .map(|entries| {
                    entries
                        .iter()
                        .filter_map(|entry| entry.as_str())
                        .map(str::trim)
                        .filter(|entry| !entry.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            Ok(Some(ToolAction::ReadGitDiff {
                staged: flag("staged"),
                worktree: string_argument(&arguments, "worktree"),
                paths,
                stat: flag("stat"),
                base: string_argument(&arguments, "base"),
            }))
        }
        "list_worktrees" => {
            let arguments = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
                .unwrap_or(serde_json::Value::Null);
            Ok(Some(ToolAction::ListWorktrees {
                base: string_argument(&arguments, "base"),
            }))
        }
        "read_git_log" => {
            let arguments = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
                .unwrap_or(serde_json::Value::Null);
            let max_count = arguments
                .get("max_count")
                .and_then(|value| value.as_u64())
                .map(|value| value as usize);
            Ok(Some(ToolAction::ReadGitLog {
                worktree: string_argument(&arguments, "worktree"),
                base: string_argument(&arguments, "base"),
                max_count,
            }))
        }
        MCP_TOOL_SEARCH_TOOL_NAME => {
            let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
            else {
                return Ok(None);
            };
            let Some(query) = arguments
                .get("query")
                .and_then(|value| value.as_str())
                .map(str::trim)
                .filter(|value| !value.is_empty())
            else {
                return Err(ClientError::InvalidInput(
                    "mcp_tool_search requires a non-empty query".to_string(),
                ));
            };
            Ok(Some(ToolAction::McpToolSearch {
                query: query.to_string(),
            }))
        }
        "use_skill" => {
            let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&call.arguments_json)
            else {
                return Ok(None);
            };
            let Some(name) = string_argument(&arguments, "name") else {
                return Err(ClientError::InvalidInput(
                    "use_skill requires a non-empty name".to_string(),
                ));
            };
            let file = string_argument(&arguments, "file");
            let offset = match arguments.get("offset") {
                None | Some(serde_json::Value::Null) => None,
                Some(value) => match value.as_u64() {
                    Some(value) if value >= 1 => Some(value as usize),
                    _ => {
                        return Err(ClientError::InvalidInput(
                            "use_skill offset must be a whole number of 1 or greater".to_string(),
                        ));
                    }
                },
            };
            Ok(Some(ToolAction::UseSkill { name, file, offset }))
        }
        "inspect_web_page" | "run_web_scenario" => {
            WebDiagnosticCall::from_tool_call(&call.name, &call.arguments_json)
                .map(|call| call.map(ToolAction::WebDiagnostic))
        }
        name => Ok(
            parse_namespaced_tool_name(name).map(|(server_id, tool_name)| ToolAction::McpCall {
                server_id,
                tool_name,
                arguments_json: call.arguments_json.clone(),
            }),
        ),
    }
}

/// Decodes a tool call exactly as the agent's tool loop does.
///
/// This is a visibility wrapper over [`tool_action_from_call`] for MCP server
/// mode (spec 52 §5.4): the server must validate a client's call with the same
/// decoder and bounds as an in-app call, not a second implementation.
pub(crate) fn decode_tool_call(call: &ToolCall) -> Result<Option<ToolAction>> {
    tool_action_from_call(call)
}

/// The action a tool definition decodes to, from arguments generated to
/// satisfy its own schema.
///
/// Tool definitions carry no effect classification (spec 52 D2), so the server
/// asks the decoder what each definition is rather than keeping a second list
/// of names. A definition whose generated arguments do not decode has no
/// action and is therefore not a candidate.
pub(crate) fn decoded_action_for_definition(definition: &ToolDefinition) -> Option<ToolAction> {
    let call = ToolCall {
        id: String::new(),
        name: definition.name.clone(),
        arguments_json: example_arguments(&definition.parameters_json).to_string(),
    };
    tool_action_from_call(&call).ok().flatten()
}

/// A smallest value satisfying a tool definition's JSON schema, used only to
/// decode the definition's kind. Every property the schema marks required is
/// present; optional properties are omitted because the decoders do not need
/// them.
fn example_arguments(parameters_json: &str) -> serde_json::Value {
    serde_json::from_str(parameters_json)
        .map(|schema| example_for_schema(&schema))
        .unwrap_or_else(|_| serde_json::json!({}))
}

fn example_for_schema(schema: &serde_json::Value) -> serde_json::Value {
    if let Some(value) = schema
        .get("enum")
        .and_then(|values| values.as_array())
        .and_then(|values| values.first())
    {
        return value.clone();
    }
    match schema.get("type").and_then(|kind| kind.as_str()) {
        Some("object") => {
            let mut object = serde_json::Map::new();
            let properties = schema.get("properties").and_then(|value| value.as_object());
            if let Some(properties) = properties {
                let required = schema
                    .get("required")
                    .and_then(|value| value.as_array())
                    .into_iter()
                    .flatten()
                    .filter_map(|name| name.as_str());
                for name in required {
                    if let Some(property) = properties.get(name) {
                        object.insert(name.to_string(), example_for_schema(property));
                    }
                }
            }
            serde_json::Value::Object(object)
        }
        Some("array") => {
            let count = schema
                .get("minItems")
                .and_then(|value| value.as_u64())
                .unwrap_or(1)
                .max(1);
            let item = schema
                .get("items")
                .map(example_for_schema)
                .unwrap_or_else(|| serde_json::json!("x"));
            serde_json::Value::Array((0..count).map(|_| item.clone()).collect())
        }
        Some("string") => serde_json::json!("x"),
        Some("integer") => serde_json::json!(1),
        Some("number") => serde_json::json!(1.0),
        Some("boolean") => serde_json::json!(false),
        _ => serde_json::json!("x"),
    }
}

/// A trimmed, non-empty string argument, or `None`.
/// `propose_pull_request`'s arguments within their bounds (spec 37 D15).
pub(super) fn pull_request_proposal_input(
    arguments: &serde_json::Value,
) -> std::result::Result<PullRequestProposalInput, String> {
    let bounded = |key: &str,
                   max: usize,
                   required: bool|
     -> std::result::Result<Option<String>, String> {
        match string_argument(arguments, key) {
            Some(value) if value.chars().count() > max => Err(format!(
                "propose_pull_request `{key}` is longer than {max} characters"
            )),
            Some(value) => Ok(Some(value)),
            None if required => Err(format!("propose_pull_request requires a non-empty `{key}`")),
            None => Ok(None),
        }
    };
    let title = bounded("title", PULL_REQUEST_TITLE_MAX_CHARS, true)?.unwrap_or_default();
    if title.contains('\n') {
        return Err("propose_pull_request `title` must be one line".to_string());
    }
    let summary = bounded("summary", PULL_REQUEST_SUMMARY_MAX_CHARS, true)?.unwrap_or_default();
    let base = bounded("base", PULL_REQUEST_BASE_MAX_CHARS, false)?;
    let issues = bounded("issues", PULL_REQUEST_ISSUES_MAX_CHARS, false)?;
    let draft = match arguments.get("draft") {
        None | Some(serde_json::Value::Null) => true,
        Some(serde_json::Value::Bool(value)) => *value,
        Some(_) => return Err("propose_pull_request `draft` must be a boolean".to_string()),
    };
    Ok(PullRequestProposalInput {
        title,
        summary,
        base,
        issues,
        draft,
    })
}

fn string_argument(arguments: &serde_json::Value, key: &str) -> Option<String> {
    arguments
        .get(key)
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// A decoded call and what it asks for; `None` is the text-envelope fallback.
pub(super) type DecodedCall = (Option<ToolCall>, ToolAction);

/// A call that could not be decoded, with the note to feed back to the model.
type UndecodableCall = (ToolCall, String);

/// Every call in a round that decodes, in the order the model made them, plus
/// the ones that did not and the note to feed back for each.
///
/// A first-only walk used to silently drop the rest of a round, so the
/// multi-call shape spec 47 requirement 8 batches never actually reached
/// dispatch. An `Err` is a rejected call; an `Ok(None)` is a recognized tool
/// whose required arguments were missing or empty, and is reported through
/// [`undecodable_tool_call_note`] so a truncated `arguments` string still says
/// so.
pub(super) fn decodable_tool_actions(
    calls: &[ToolCall],
    truncated: bool,
) -> (Vec<DecodedCall>, Vec<UndecodableCall>) {
    let mut actions = Vec::new();
    let mut undecodable = Vec::new();
    for call in calls {
        match tool_action_from_call(call) {
            Ok(Some(action)) => actions.push((Some(call.clone()), action)),
            Ok(None) => undecodable.push((call.clone(), undecodable_tool_call_note(call, truncated))),
            Err(error) => undecodable.push((
                call.clone(),
                format!(
                    "Your `{}` call was rejected before execution: {error}. Retry with well-formed arguments matching the tool schema.",
                    call.name
                ),
            )),
        }
    }
    (actions, undecodable)
}

/// Feedback for a tool call whose arguments couldn't be decoded. When the
/// provider truncated the response, says so explicitly and asks for a smaller
/// call — retrying the same oversized patch would just truncate again.
fn undecodable_tool_call_note(call: &ToolCall, truncated: bool) -> String {
    let name = &call.name;
    if truncated {
        format!(
            "Your `{name}` call was cut off because the response reached the model's maximum output length, so its arguments were incomplete and could not be used. Nothing was changed. Retry with a smaller call: for a patch, propose fewer files at a time — a single file per call if needed — and send the rest in follow-up calls."
        )
    } else {
        format!(
            "Your `{name}` call could not be decoded: the arguments were not valid JSON matching the tool's schema. Nothing was changed. Retry with well-formed arguments."
        )
    }
}

/// `Ok(None)` for arguments that are no proposal at all, an error that names
/// the file for one whose content is missing. Missing content must never become
/// an empty text: the patch would then empty the file.
fn generated_edit_from_tool_call(call: &ToolCall) -> Result<Option<GeneratedEdit>> {
    let Ok(arguments) = serde_json::from_str::<serde_json::Value>(&call.arguments_json) else {
        return Ok(None);
    };
    let text = |value: &serde_json::Value, key: &str| {
        value
            .get(key)
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let summary = text(&arguments, "summary").unwrap_or_else(|| "Proposed model edit".to_string());
    let Some(files) = arguments
        .get("files")
        .and_then(|value| value.as_array())
        .filter(|files| !files.is_empty())
    else {
        return Ok(None);
    };
    let mut changes = Vec::new();
    for file in files {
        let Some(path) = text(file, "path") else {
            return Ok(None);
        };
        let status = text(file, "status");
        let new_content = match file.get("content").and_then(|value| value.as_str()) {
            Some(content) => content.to_string(),
            None if status.as_deref() == Some("deleted") => String::new(),
            None => return Err(crate::edit::missing_content(&path)),
        };
        changes.push(ProposedChange {
            path,
            new_content,
            status,
            allow_restricted: false,
        });
    }
    Ok(Some(GeneratedEdit { summary, changes }))
}

fn command_request_from_tool_call(call: &ToolCall) -> Option<CommandRequest> {
    if call.name != "run_command" {
        return None;
    }
    let arguments: serde_json::Value = serde_json::from_str(&call.arguments_json).ok()?;
    let command = arguments.get("command")?.as_str()?.trim().to_string();
    if command.is_empty() {
        return None;
    }
    let reason = arguments
        .get("reason")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("Assistant requested a local command")
        .to_string();
    let working_directory = arguments
        .get("working_directory")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    Some(CommandRequest {
        command,
        reason,
        working_directory,
    })
}

pub(super) fn parse_command_request(value: &str) -> Option<CommandRequest> {
    let marker_start = value.find("DAMAIAN_COMMAND_V1")?;
    let envelope = &value[marker_start..];
    let envelope = if let Some(end_start) = envelope.find("END_COMMAND") {
        &envelope[..end_start + "END_COMMAND".len()]
    } else {
        envelope
    };
    let mut command = String::new();
    let mut reason = String::new();
    let mut working_directory: Option<String> = None;
    // A command may span lines (a here-doc, a multi-line script): every line
    // after `COMMAND:` up to the next field or `END_COMMAND` belongs to it,
    // verbatim, because a here-doc's body and terminator are whitespace-
    // sensitive. Keeping only the first line once ran `cat > f <<'EOF'` alone
    // and emptied the file, while the approval card showed that one line.
    let mut in_command = false;
    for raw_line in envelope.lines() {
        let line = raw_line.trim();
        if let Some(value) = line.strip_prefix("COMMAND:") {
            command = value.trim().to_string();
            in_command = true;
            continue;
        }
        let is_field = line.starts_with("REASON:")
            || line.starts_with("WORKING_DIRECTORY:")
            || line == "END_COMMAND";
        if in_command && !is_field {
            if !command.is_empty() {
                command.push('\n');
            }
            command.push_str(raw_line);
            continue;
        }
        in_command = false;
        if let Some(value) = line.strip_prefix("REASON:") {
            reason = value.trim().to_string();
        } else if let Some(value) = line.strip_prefix("WORKING_DIRECTORY:") {
            let value = value.trim();
            if !value.is_empty() {
                working_directory = Some(value.to_string());
            }
        } else if line.trim() == "END_COMMAND" {
            break;
        }
    }
    // Blank lines between the command and the next field are not part of it.
    let command = command.trim_end().to_string();
    if command.is_empty() {
        return None;
    }
    if reason.is_empty() {
        reason = "Assistant requested a local command".to_string();
    }
    Some(CommandRequest {
        command,
        reason,
        working_directory,
    })
}
