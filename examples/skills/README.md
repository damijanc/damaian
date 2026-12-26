# Example skills

Two working skills that show the package format. Damaian never installs them.
Copy one into your own skills with the command line, then turn it on for use:

```sh
damaian skill-add examples/skills/security-review
damaian skill-enable /path/to/repo security-review
damaian ask /path/to/repo --skill security-review "Check my uncommitted changes."
```

| Skill | Use it to |
|---|---|
| `dependency-upgrade` | upgrade one dependency, with its breaking changes checked |
| `security-review` | look for security problems in a change or a part of the code |

A skill's front matter says what it expects to need. It grants nothing: every
command still takes your usual approval, and the session mode still applies.
