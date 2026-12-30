# Contributing

Issues and pull requests are welcome. The architecture, the conventions of the code and
the roadmap are in [CLAUDE.md](CLAUDE.md); how to build, in the [README](README.md).

## From an issue to `main`

1. **Every piece of work starts with an issue**, which says what is wrong or missing.
2. **One short branch for each issue**, from an up-to-date `main`, named
   `type/number-few-words`: `fix/12-espacios-al-editar`.
3. **Changes reach `main` through a pull request**, reviewed by the other person. Write
   `Closes #12` in its description, so that the issue is closed when it is merged.
4. **Merge it with a merge commit**, not by squashing or rebasing, so that the commits
   keep their messages and signatures. The branch is deleted after that.

Nobody pushes straight to `main`, and **its history is not rewritten again**. If your
branch falls behind, merge `main` into it or rebase your own branch.

Before asking for a review, these must pass:

```bash
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release
```

## Commit messages

```
type(PDF #N): Description that starts with a capital letter
```

For example: `fix(PDF #12): Keep spaces when replacing text`

- `PDF` is always the same, and `N` is the number of the issue.
- Types: `feat`, `fix`, `docs`, `style`, `refactor`, `perf`, `test`, `build`, `ci`,
  `chore`, `revert`.
- In English and in the imperative ("Add", not "Added"), with no period at the end and
  72 characters at most.
- If it needs an explanation, leave an empty line and write it below: why, more than what.
- Merge commits keep the message that git or Forgejo gives them.
- `git revert` writes a message of its own: change it to `revert(PDF #N): …`.

### Turn on the check

Once in each clone:

```bash
git config core.hooksPath .githooks
```

From then on git refuses a message without this format. To turn it off:
`git config --unset core.hooksPath`. On Windows it works with Git for Windows. Forgejo
Actions makes the same check on every pull request, once there is a runner
([docs/CI.md](docs/CI.md)).
