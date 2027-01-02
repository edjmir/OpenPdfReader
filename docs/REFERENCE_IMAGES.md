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

## No tolerance
Every pixel must be the same. An accent or the dot of a letter is as little as 4 pixels, so allowing a
few would let it go missing; and a slightly lighter highlight changes its colours by very little.

It can be exact because it was measured: the same page is always drawn identical, and also with
another cairo and FreeType (above). Another processor was not tried. If a version draws something
else, the message says so: **don't add a tolerance to get past it**.

The tests check that these are noticed: each mark of 6 pixels or less going missing, a letter without
its accent, a letter moved half a pixel, a thin line that is gone, a whole page 5 of 255 darker, and a
highlight 4 of 255 lighter.

## What the images show
They are drawn with the same call as the pages of the window (`render_into`), at 100 %, and a test of
the program checks that the thread that draws for the window gives the same pixels. What is only on
screen is not covered: changes not saved yet, which the interface draws over the page, and other zooms.

Two of them may look odd:
- `image_shared.png` is the second page of `images.pdf`, which has **only a black square**: one black
  pixel, enlarged. It is the picture that both pages share; the photo of four colours is only on the
  first one (`image_wide.png`). Nothing is missing.
- `scan.png` is a picture of 2x2 pixels that fills the page. It is compared twice: as it is, and with
  the invisible layer of recognized text.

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
