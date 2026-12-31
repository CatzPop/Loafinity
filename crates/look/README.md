# loaf-look
Colours, sizes, movement and parts of the window. The drawing is `docs/look/mockup.html`, the rules are in `docs/look/README.md`.

- See everything: `cargo run -p loaf-look --example gallery -- --shot <file>`; also `--time <s>`, `--text small|normal|large`, `--less-movement`, `--scale 2`.
  `--window` opens it over what you are doing, so only when somebody asks. Its first screen is situation 1 of the mockup, in the same places.
- `apply(ctx)` once before the first frame, then `follow_system(ctx)`, and that again when the window gets the focus.
- Nothing lies between two parts by itself: `ui.add_space`, or `column` for messages. Text through `text`, `side`, `strong`, `mono`, ...: they set the
  height of a line, a plain `ui.label("..")` doesn't.
- In a list that changes, `ui.push_id(<chat>)` around each line; `glide` takes it to its new place, `slide_in` is for a new message.
- What moves asks for its next frame itself, only while it can be seen. `still: true` when all chats are paused.

## Other than in the mockup, on purpose
- Every line of code has room for its sign, also one that didn't change; the mockup forgot it on two lines.
- One heavier letter (600) instead of two. "Loafinity" is a little lighter for it.
- The text size makes everything bigger, distances too, so nothing falls out of its place.

## Not there yet
- Letters of Chinese, Japanese, Korean and Hindi, among others: they show as boxes (step 3.18 of the board).
- On Mac and Linux it only went through `cargo check`: fonts and the question about less movement were never run there (step 3.15).
