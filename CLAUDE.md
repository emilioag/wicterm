# wicterm: notes for working on the code

## Panels and scrolling

Any panel whose content can grow taller than its area (a form, a list, a
detail pane) draws its body through `gui::scroll::Scroll`, never straight
into the area:

- `let mut y = st.scroll.begin(r, view, line_h);` turns on the renderer's
  clip for `view` and returns the y of the content's top;
- draw from there down, pushing hits as usual;
- `st.scroll.end(r, y, hits, first_hit, bar_color);` turns the clip off,
  draws the bar when it does not fit and cuts the hits to the view;
- the wheel handler calls `st.scroll.wheel(x, y, lines)`, and keyboard moves
  call `reveal(top, bottom)` (content y, from `content_y`) on the item they go
  to.

`Renderer::clip_to` / `set_clip` clip anything (rects and text) to a box, and
nest. The database view's form and connections list (dbview.rs) are examples.
