---
name: dependency-upgrade
description: Upgrade one named dependency to a chosen version, after checking its breaking changes against how this repository uses it.
version: 1.0.0
modes: [plan, code]
tools: [read_file, search_content, run_command, edit_file, propose_patch]
network: none
memory: none
completion: The dependency is at the chosen version, the project's own checks pass, and the answer lists every breaking change with where it applies here.
---
# Dependency upgrade

Upgrade one dependency at a time. If the user named none, or no target
version, ask.

1. Find the manifest and the lock file, and the version in use now.
   `reference/ecosystems.md` lists where each ecosystem keeps them.
2. Find every place the repository uses the dependency.
3. List the breaking changes between the two versions. Use a changelog that is
   in the repository or that the user gives you. If you have neither, say that
   you are working from memory and may be wrong, and ask for the changelog.
4. For each breaking change, say whether it applies here and where. Show this
   before you change anything.
5. Change the manifest, then update the lock file with the package manager.
   Never edit a lock file by hand.
6. Change the code that the breaking changes affect, and nothing else.
7. Run the project's own build and tests.

Stop and report if the upgrade also forces another dependency up a major
version. That is a decision for the user.
