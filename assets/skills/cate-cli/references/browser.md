# The browser panel

Contents: the loop, commands, snapshots and element ids, how actions wait,
tabs, files, dialogs, signing in, console and network, screenshots.

`cate browser` drives the page in a Cate browser panel, the same page the
person sees. A Cate window that shows the panel must be connected. There are
no CSS selectors and no page evaluation: you name an element by its numeric id
from an accessibility snapshot, or by the role and name the snapshot shows.

Open a browser panel with `cate panel create browser <url>`. Every page
command acts on the active tab of the target browser panel (`--panel <id>`,
your `cate panel set` selection, or Cate's automatic choice).

## The loop

```bash
cate browser goto http://localhost:5173/login
cate browser snapshot                       # read the tree, note the ids
cate browser fill 17 "user@example.com"
cate browser click --role button --name "Sign in"
cate browser wait --text "Welcome"          # prove the result, then read on
```

Look before you act, act on an id or role and name from the latest snapshot,
then verify. Do not guess ids or coordinates. A dispatched click is not proof
that a business operation completed: wait for its result or read the next
state.

## Commands

```bash
# Navigation
cate browser goto https://example.com
cate browser back
cate browser forward
cate browser reload

# Reading the page
cate browser snapshot              # accessibility tree with element ids (--screenshot adds an image)
cate browser snapshot 84           # only element 84 and what is inside it (the main landmark, say)
cate browser screenshot            # saves an image in .cate/tmp and prints its path
cate browser find --role link      # only the matching elements, with their ids
cate browser attr 42 href
cate browser wait --text "Saved"
cate browser wait --element 42 --state enabled
cate browser wait --url '**/done'  # * stands for any part of the address

# Acting on elements
cate browser click 42              # or a point: cate browser click '[400,300]'
cate browser click --role button --name "Save"   # by role and name instead of an id
cate browser click 42 --count 2    # double click; --button right or middle
cate browser hover 42              # opens hover menus and tooltips
cate browser fill 17 "user@example.com"
cate browser type "more text"      # inserts at the focused field
cate browser press Enter           # keys and shortcuts: Escape, Shift+Tab, Meta+a
cate browser select 34 Germany     # an option's label or value
cate browser check 5               # --no-checked to uncheck
cate browser scroll down           # up, left, right; --target 12 scrolls an element, --pages 3 goes further
cate browser drag '[100,100]' '[300,200]'
cate browser select-text 17 "word"
cate browser upload 42 report.pdf  # see "Files"
cate browser download /report.pdf  # a URL relative to the page, or the page itself
cate browser downloads             # what the panel's pages saved, newest first
cate browser dialog accept         # see "Dialogs"

# Logs
cate browser console --level error # console messages and uncaught errors
cate browser network --failed      # requests (--filter api/ narrows)

# The panel
cate browser viewport mobile       # desktop, compact (the panel's size), custom --width --height
cate browser resize 900 700        # the panel's size on its canvas
```

## Snapshots and element ids

A snapshot lists elements as `- role "name" [state, id=N]`, nested under
their landmarks; states appear only when they tell you something (`checked`,
`disabled`, `collapsed`, `focused`).

A snapshot covers the whole page, not only what is on screen. `offscreen`
marks elements outside the viewport: act on them by id anyway, since every
action scrolls its element into view first. Use `cate browser scroll` only for
content that is not in the snapshot yet, such as lazy-loaded lists, then take
another snapshot. Screenshots and `[x,y]` points cover the viewport only:
prefer ids.

Choose from a native dropdown with `cate browser select <id> <label>`.

Ids stay the same for an element while the page keeps its document; after a
navigation, use the ids of a new snapshot. A long tree prints its first part
and saves the whole tree to a file whose path it prints: search that file
instead of printing it.

`--role` and `--name` find the element in the page as it is now: the role as
the snapshot prints it, and the name matched as contained text in any case
(`--exact` for the whole name, same case). They must match exactly one element
to act on it; `cate browser find` prints the matches and acts on nothing.

## How actions wait

A click waits a few seconds (--timeout in ms) for its element to be visible,
enabled and not covered; if something stays on top, the error names it. Actions print that the
page took the input, not what changed: use `cate browser wait`, then
`cate browser snapshot`.

Keys and text are real input: Enter submits forms. `cate browser fill`
replaces a field's whole text; `cate browser type` inserts at the selection of
the focused field.

`cate browser press` with Meta+c or Meta+x keeps the text for your next
Meta+v. It never reads or changes the person's clipboard.

## Tabs

```bash
cate browser tab list                   # tabs of the target browser panel
cate browser tab new https://example.com   # opens a tab and makes it active
cate browser tab select t2
cate browser tab close                  # the active tab, or: tab close t3
```

`cate browser goto`, `cate browser back`, `cate browser forward` and
`cate browser reload` change what a tab shows and never open one. The person
shares the panel and can switch, open and close tabs too. Close the tabs you
opened when you are done, unless the person should keep them.

## Files

`cate browser upload <id> <file>` chooses files for a file input. The id can
be the input (the snapshot marks it `file input`), its label, or the button
that opens the file chooser. Several files work when the input takes several.
If a click of yours opened a file chooser, answer it with
`cate browser upload chooser <file>`. For a drop area with no chooser,
`--drop` drops the files on the element.

Files must be inside the workspace; copy anything else into it first.

A download lands in the Downloads folder of the computer that shows the page,
up to 512 MB of it is also copied to the workspace. `cate browser downloads`
prints the file's path when the workspace is on that computer.

## Dialogs

A page's `alert`, `confirm` or `prompt` blocks the page until it is answered:
`cate browser dialog accept` (OK) or `cate browser dialog dismiss` (Cancel),
with `--text` for a prompt's answer. The person sees the same dialog and may
answer it first.

## Signing in

There is no command for saved logins. Ask the person to sign in; never ask
them for a password.

## Console and network

`cate browser console` prints the page's console messages and uncaught errors,
`cate browser network` its requests (`--failed` for failures and 4xx/5xx,
`--filter` by URL text). `--clear` forgets what was printed.

## Screenshots

Open the printed image path with your image-viewing tool; shell output cannot
attach pixels to the model.
