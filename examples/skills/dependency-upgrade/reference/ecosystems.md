# Where versions live

| Ecosystem | Manifest | Lock file | Update one dependency |
|---|---|---|---|
| Rust | `Cargo.toml` | `Cargo.lock` | `cargo update -p <name>` |
| Node.js | `package.json` | `package-lock.json` | `npm install <name>@<version>` |
| Python | `pyproject.toml` | `uv.lock`, `poetry.lock` | `uv lock --upgrade-package <name>` |
| Go | `go.mod` | `go.sum` | `go get <module>@<version>` |

A workspace can have several manifests that name the same dependency. Search
for the name in all of them before you change one.
