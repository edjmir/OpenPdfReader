# Reference images

Some pages are drawn in every test run and compared with an image of how they must look, so that a
change nobody wanted in fonts, marks, stamps or forms is noticed.

- `tests/golden/`: the images, and in `versions.txt` what they were made with.
- `tests/support/golden.rs`: the list of pages and the comparison.
- `crates/pdf-render/tests/golden.rs`: the tests.
- `tests/fonts/`: the only fonts that are seen while drawing. Their licences are in `LICENSES.md`.

## The official version
Poppler, cairo and FreeType can draw differently in each version, so the images are of **one**, the
one in `versions.txt`. It should be that of the Flatpak, which is what most people will use. There is
no Flatpak yet, so **for now it is Fedora 45**. When the Flatpak exists, the images are made again
with its versions.

The cairo and FreeType of the freedesktop 26.08 runtime were tried with the Poppler of Fedora, and
all the images came out identical.

CI is prepared for Ubuntu and does not run yet (`docs/CI.md`). Its Poppler is another one: if pages
differ there, better run it on the official system than keep images for it.

## When a page does not look the same
The test fails on every computer, and the message says which case it is:

| Message | What it means |
|---------|---------------|
| `FAULT WITH THE OFFICIAL VERSION` | The program draws something else. It is a fault, or a change that was wanted |
| `FAULT WITH A VERSION THAT HAS ITS OWN REFERENCES` | The same, in the other versions that we use |
| `ANOTHER VERSION` | It may come from the libraries. Try with the official version before looking for a fault |

It also says where three images were left for each page: `expected.png`, `obtained.png` and
`difference.png`, which has in red the pixels that are others.

## Tolerance
A pixel is another one when a colour changes more than 8 of 255, and a page fails with more than 6 of
them. The same versions always gave identical images, so this only leaves room for rounding. A letter
moved half a pixel changes 56 pixels, and a test checks that it is noticed. **Don't raise it to get
past a difference**: that hides faults.

## Writing images
The tests never write them. It is a command of its own:

```sh
cargo run -p pdf-render --example update_golden                    # writes nothing: says what changed
cargo run -p pdf-render --example update_golden -- marks stamps    # these pages
```

Look at each image, and say in the pull request why it changed.

- It refuses to write with another version than the official one.
- `--official` makes them all again, and this computer becomes the official version.
- `--apart marks` keeps an image only for the version of this computer, in a folder named after it,
  and only if it does not look like the official one. **Only for versions that we really use**: when
  one is no longer used, delete its folder.

To add a page, add it to `cases()` and write its image with the command.
