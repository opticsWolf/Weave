# widget_icons

Tabler outline icons, MIT licensed (see `LICENSE`, (c) Pawel Kuna),
from [Tabler Icons](https://tabler.io/icons) 3.48.0.

This is the shared pool: `SyncButton`, `SyncToolButton` and
`widgetcore.menus` all resolve stems against it, so a widget or node
that wants one of these names gets it with no per-plugin setup.

It is **curated, not the whole pack**. Icons land here when something
in the tree uses them -- 5166 files to serve a couple of hundred would
be paid for on every clone, and `SvgIconLoader` reads the directory
eagerly at startup.

## Adding one

Take the upstream outline SVG and put it in house form:

    stroke-width="2"         ->  stroke-width="1.5"
    attributes one per line  ->  one line

Keep `currentColor` -- the loader fast-paths it with a string replace
instead of a regex, so tinting is cheaper than for an icon that hard-
codes its colour.

Check `SvgIconLoader.has()` before adding: the name you want may
already be here under a Tabler spelling (`circle-check`, not
`check_circle`; `user-plus`, not `person_add`).

## Do not overwrite

Some of these predate the current upstream geometry and a few were
hand-tuned. Re-importing a name that already exists would change an
icon already drawn on saved canvases, so an import adds only names
that are absent.
