---
name: security-review
description: Look for security problems in the current change, or in the part of the code the user names, and report only what can be reached.
version: 1.0.0
modes: [ask, plan, review]
tools: [read_git_diff, read_file, search_content, search_codebase, list_directory]
network: none
memory: none
completion: Every finding names the untrusted input, the path it takes and the file and line where it does harm, or the answer says that nothing was found.
---
# Security review

Report problems. Do not write an exploit, and do not change code.

1. Settle the scope: the current diff, or the part the user named.
2. List where untrusted input enters that scope: requests, files, environment
   variables, command output, repository content, model output.
3. Follow each input to where it is used. `reference/sinks.md` lists the uses
   that do harm.
4. For each one, find what stops it. Read the check itself. A function name such
   as `sanitize` proves nothing.
5. Report it only if the input can really reach the harmful use.

Never print a credential you find. Name the file and line, say what kind it
is, and say that it has to be replaced, because removing it from the code does
not make it secret again.

## The answer

For each finding give the input, the path, the file and line, what an attacker
gains, and the fix. Order by what an attacker gains. List separately anything
that looks wrong but that you could not show to be reachable.
