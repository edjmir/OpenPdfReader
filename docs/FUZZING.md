# Damaged files and fuzzing

A bad file must end in a clear error, never in a crash, a hang or full memory. Two things
look after it.

## In every test run
`crates/pdf-write/tests/robustness.rs` and `crates/pdf-render/tests/robustness.rs` open:

- the files of `tests/corpus/broken/`, each wrong in one way. `generate_malformed.py` makes them;
- 600 files of the corpus with something changed at random, always the same ones (200 to write
  and 400 to read).

Each group is opened in another process, so a crash or a hang names the file, or the seed of the
mutation and the command that repeats it. All of it adds some 20 seconds. Trying new seeds is
for the fuzz targets, but more of them can be asked for:

```sh
OPENPDFREADER_MUTATIONS=20000 cargo test -p pdf-write --test robustness
OPENPDFREADER_FIRST_MUTATION=1234 OPENPDFREADER_MUTATIONS=1 cargo test -p pdf-write --test robustness   # only one
```

## Before each version
The fuzz targets are in `fuzz/`, out of the workspace, and run for **one hour each**. They go
all at the same time: an hour in total, with 4 cores and 8 GB of memory at most.

| Target | What it tries |
|--------|---------------|
| `lists` | What is listed when a document is opened |
| `page_content` | The operators of a page: pictures and words |
| `replace_text` | Replacing a word, with fonts that say odd things of their letters |
| `save_and_merge` | Saving with changes, and merging |

They need nightly Rust, which does not replace the usual one, and qpdf:

```sh
rustup toolchain install nightly --profile minimal
cargo install cargo-fuzz --locked
fuzz/run.sh                     # all, one hour
fuzz/run.sh 60 page_content     # one, a minute
```

What they learn and what fails stays out of the repository, in `~/.cache/openpdfreader-fuzz`
or wherever `OPENPDFREADER_FUZZ` says. **Never give them private documents**: they start from
the files of the corpus.

When one fails, make the file smaller (`cargo +nightly fuzz tmin TARGET FILE`), fix the fault and
add the small file to `generate_malformed.py`, or a test beside the code.

## What is not covered yet
- Reading with Poppler has no fuzz target. Some files hang it or fill the memory, so it waits
  until files are opened in a process that can be stopped (#51).
- Protected files are left out of the fuzz targets: qpdf, another program, reads them.
