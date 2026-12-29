## `ui_gpu_canvas`: views that draw themselves

`crates/editor/ui_gpu_canvas` draws boxes, text, lines, triangles, diamonds and
pictures into a GPU surface of the view's own, in one instanced draw. Use it
for a dense view that pans or zooms (the profiler and sequencer timelines do):
show `wgpu_surface(canvas.surface(window))`, call `GpuCanvas::draw` from a
`gpui::canvas` paint, and on pan or zoom call `draw` then
`Window::refresh_buffers`, which lays out and paints nothing else. Do not copy
the renderer into a view.
