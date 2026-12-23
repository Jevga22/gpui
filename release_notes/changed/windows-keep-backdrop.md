gpui_renderer_d3d11: Without a GPU, windows now keep a large image that stays
behind their contents, such as the wallpaper of a chat, and copy its pixels
instead of sampling it in every frame. This takes one more texture of the size
of the window.
