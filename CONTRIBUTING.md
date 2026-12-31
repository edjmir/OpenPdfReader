# Contributing

Issues and pull requests are welcome. What is planned is in the
[roadmap](ROADMAP.md); the architecture and the conventions of the code, in
[CLAUDE.md](CLAUDE.md); how to build, in the [README](README.md).

## Set up your copy

The project is [OpenProjects/OpenPdfReader](https://edjmir.com/OpenProjects/OpenPdfReader):

```bash
git clone ssh://git@edjmir.com/OpenProjects/OpenPdfReader.git
cd OpenPdfReader
git config core.hooksPath .githooks               # checks the commit messages
```

Branches are pushed to the project itself. Without permission to write there, make a fork,
push your branch to it and open the pull request from it; the rest is the same.

## From an issue to `main`

1. **Every piece of work starts with an issue** of the project, which says what is wrong
   or missing.
2. **One short branch for each issue**, named `type/number-few-words`, from the latest
   `main`:

   ```bash
   git switch main && git pull
   git switch -c fix/12-espacios-al-editar
   git push -u origin fix/12-espacios-al-editar
   ```
3. **Changes reach `main` through a pull request**, reviewed by the other person. Write
   `Closes #12` in its description, so that the issue is closed when it is merged. Check
   that it has your last commit before merging it.
4. **Merge it with a merge commit**, not by squashing or rebasing, so that the commits
   keep their messages and signatures. Then delete the branch.

`main` is protected: nobody pushes straight to it, and **its history is not rewritten
again** (it was on 2026-12-30: a clone or a fork from before then has to be made anew). If
your branch falls behind, merge `main` into it or rebase your own branch.

Before asking for a review, these must pass:

```bash
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release
```

## Labels

They belong to the organization, and each one says what it is for in the list of labels.

| Group | How many | What it says |
|-------|----------|--------------|
| `type/` | Exactly one | What kind of work it is: `bug`, `feature`, `improvement`, `docs`, `maintenance` or `packaging` |
| `area/` | Two at most | The part of the program it is about; none if it is about no part |
| `platform/` | Only if needed | It is about one system in particular |
| `priority/` | One at most | `high` goes first, `low` can wait; without it, the usual order |
| `status/` | One at most | What it is waiting for: `needs-triage`, `needs-info` or `blocked` |

Closed issues have neither `priority/` nor `status/`. The maintainers choose which ones are
a `good first issue`.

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
- **No line names an AI as an author**: neither `Co-Authored-By: Claude …` nor
  "Generated with Claude Code". People who co-author a commit are named as usual.
- Merge commits keep the message that git or Forgejo gives them.
- `git revert` writes a message of its own: change it to `revert(PDF #N): …`.

### Turn on the check

If you did not do it when setting up your copy, once in each clone:

```bash
git config core.hooksPath .githooks
```

From then on git refuses a message without this format. To turn it off:
`git config --unset core.hooksPath`. On Windows it works with Git for Windows. Forgejo
Actions makes the same check on the new commits of every pull request, once there is a runner
([docs/CI.md](docs/CI.md)).
