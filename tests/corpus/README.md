# Test corpus

Every PDF here is either **generated** by the scripts beside it (`generate.py`,
`generate_signed.py`, `generate_typeset.py`, `generate_restricted.py`, `generate_malformed.py`;
re-run them to rebuild them) or otherwise free to redistribute. Do not commit documents you do not
have the rights to — papers, books, forms from a company or university.

To test against a real-world document you cannot share, put it at
`tests/corpus/local-<anything>.pdf`. Files with that name are git-ignored, and
the tests that can use one fall back to a small generated file when it is
absent, so nobody else needs it.

Those in `broken/` are damaged on purpose: see `docs/FUZZING.md`. Those in `golden/`, made by
`generate_golden.py`, are for the reference images: see `docs/REFERENCE_IMAGES.md`.
