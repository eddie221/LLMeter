# UI/UX review (Dec 18, 2026)

Reviewed the desktop app built from `main` at `9701f55`, which already includes the `claude/uiux-review` changes (one-time "API key created" dialog and dialog polish). Every page and the reachable dialogs were opened and screenshotted through the Tauri MCP bridge at 1280x800 on a fresh, empty database.

## Across the app

1. **No visual identity.** The app is stock Mantine dark: grey panels, one blue, system font. Nothing says "token meter". This is the main reason for the style directions in `design/mockups/`.
2. **Dialog titles are inconsistent.** "Server settings" is bold and large, "Load model" medium, "API key created", "Select date range", "Edit user", "New skill" and "Create chat group" are regular weight. Pick one title style.
3. **Too many outlined buttons with different colours.** Refresh is blue-outlined, Settings/Clear white-outlined, Edit blue, Delete red, Cancel white. Secondary actions should share one style; colour should mean something (destructive = red).
4. **Every page repeats a "Refresh" button** in the header. Most data could refresh itself or on focus; keep it only where a manual refresh is meaningful (Logs, Queue).
5. **Table controls take a whole row** (Search + Rows + Previous/Page/Next) even for tables with one row. Hide paging until there is more than one page.
6. **Nav naming is mixed.** Sidebar says "Server" but the page holds Server and Models tabs; the profile is reached by clicking the user's name; "Admin" holds users and keys. Suggest: Server & models, Users & keys, Profile.

## Pages

- **Dashboard**: two time-range controls (the 7 days button row and the 7D segmented control under the charts) and two user controls (All users / Mine toggle plus an All users select). Merge into one filter bar. The three donut charts show the same "No data" state three times when empty; one empty state is enough. The summary card lists eight numbers at equal weight; total tokens should lead.
- **Server**: "Control service is awake" next to a "Stopped" switch reads as a contradiction. The log panel dominates the page and shows pip install output to every user.
- **Models tab**: the Load Settings side panel is shown, disabled, before any model is picked; it is noise until a model is selected. The context-length slider's "512" min label is clipped at the left edge.
- **Chat**: three ways to start (New chat, + Chat, New Folder). "New Folder" opens a dialog called "Create chat group"; use one word.
- **Queue**: fine. "Your earliest place in line" shows "-" (hyphen) where the rest of the app uses "—".
- **Logs**: the Columns toggle panel is always open and takes the space of five table rows. Move it into a "Columns" menu. The empty state sits at the bottom of an empty table frame.
- **Skills**: fine; the explanation line duplicates the subtitle.
- **Admin**: Create user and Create API key forms are always open, so the users table starts below the fold. Make both actions buttons that open dialogs, and lead with the table.
- **Settings**: long paths are cut off with no way to see the end except the copy button. Show the path relative to the app-data folder, or wrap.
- **Profile**: the Create key button sits among the search and paging controls; give it its own place in the card header.

## Dialogs

- **API key created** (new on main): good content and a clear warning. Missing: a ready-to-paste example (`curl` with the base URL), and the "I have saved the key" button is the only way out but looks like a secondary button.
- **Create API key**: fine.
- **Load model** with no models: a dead end; add a button that goes to Import model.
- **Import model**: very large (95vw) with a resize handle in the corner; "Select a model from the list" fills most of the dialog while models load.
- **Server settings**: long single column; the four sections could be tabs or a two-column layout.
- **Select date range**: calendar digits are much larger than any other text in the app; today is not marked.
- **Edit user**, **New skill**, **Create chat group**: fine apart from the title style above.
