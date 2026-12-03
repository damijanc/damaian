use super::tool_decoding::parse_command_request;

#[test]
fn a_single_line_command_parses_as_before() {
    let request = parse_command_request(
        "Checking.\n\nDAMAIAN_COMMAND_V1\nCOMMAND: git status\nREASON: Look.\nEND_COMMAND\nAfter.",
    )
    .unwrap();
    assert_eq!(request.command, "git status");
    assert_eq!(request.reason, "Look.");
    assert_eq!(request.working_directory, None);
}

#[test]
fn lines_after_command_up_to_the_next_field_are_kept_verbatim() {
    let request = parse_command_request(
        "DAMAIAN_COMMAND_V1\nCOMMAND: cat > a.md <<'EOF'\n# A\n\n  indented\nEOF\n\nREASON: Write it.\nWORKING_DIRECTORY: docs\nEND_COMMAND\n",
    )
    .unwrap();
    assert_eq!(
        request.command,
        "cat > a.md <<'EOF'\n# A\n\n  indented\nEOF"
    );
    assert_eq!(request.reason, "Write it.");
    assert_eq!(request.working_directory.as_deref(), Some("docs"));
}

#[test]
fn a_command_may_follow_the_other_fields_and_start_on_its_own_line() {
    let request = parse_command_request(
        "DAMAIAN_COMMAND_V1\nREASON: Two steps.\nCOMMAND:\nmkdir -p out\ntouch out/x\nEND_COMMAND",
    )
    .unwrap();
    assert_eq!(request.command, "mkdir -p out\ntouch out/x");
    assert_eq!(request.reason, "Two steps.");
}

#[test]
fn nothing_after_end_command_joins_the_command() {
    let request =
        parse_command_request("DAMAIAN_COMMAND_V1\nCOMMAND: ls\nEND_COMMAND\nrm -rf src\n")
            .unwrap();
    assert_eq!(request.command, "ls");
}

#[test]
fn an_empty_command_is_still_no_request() {
    assert!(
        parse_command_request("DAMAIAN_COMMAND_V1\nCOMMAND:\n\nREASON: x\nEND_COMMAND").is_none()
    );
}
