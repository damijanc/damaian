# Example skills

Three working skills that show the package format. Damaian never installs them.
Copy one into your own skills with the command line, then turn it on for use:

```sh
damaian skill-add examples/skills/code-review
damaian skill-enable /path/to/repo code-review
damaian ask /path/to/repo --skill code-review "Review my uncommitted changes."
```

| Skill | Use it to |
|---|---|
| `code-review` | review the uncommitted changes and list what is wrong with them |
| `dependency-upgrade` | upgrade one dependency, with its breaking changes checked |
| `security-review` | look for security problems in a change or a part of the code |

A skill's front matter says what it expects to need. It grants nothing: every
command still takes your usual approval, and the session mode still applies.
