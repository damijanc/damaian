# Uses that do harm

- **Commands.** A shell string built from input; an argument that can start
  with `-`.
- **Files.** A path joined from input; `..`, an absolute path or a symlink; an
  archive entry's own name.
- **Queries.** SQL or another query language built by joining strings.
- **Network.** A URL from input that can reach an internal address; a redirect
  that is followed without a new check.
- **Output.** Input placed in HTML, a terminal or a log without escaping.
- **Deserialisation.** A format that can create arbitrary objects.
- **Access.** An identifier from the request used without checking who owns it.
- **Secrets.** A credential in code, a log, an error message or a URL.
