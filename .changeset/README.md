# Terminal Host Changesets

Record a source release with a Changeset targeting the private
`@lapismd/terminal-host` version. The preview workflow uses a disposable
metadata package and the locked Changesets CLI. Review the emitted version
plan and use its Cargo manifests and changelog in the version pull request.
Tag the verified main commit as `terminal-host@<version>`.
