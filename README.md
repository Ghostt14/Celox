# Celox

A fast, light launcher for Windows. File search, calculator, graphs, colors,
Wikipedia, web search, screenshots and clipboard history in one small native
window.

## Features

| Feature | What it does |
| --- | --- |
| **Search** | Files, folders and apps as you type. Uses Everything when it runs; falls back to `es.exe`, then a built-in Start Menu and folder index. Finds exact names, prefixes, initials, typos and wildcards. |
| **Results** | 40 results per search by default. Your own result priority order decides what sits on top. Exact names stay in their own slot. |
| **Calculator** | Type math (`2^10`, `sqrt(16)`, `sin(pi/2)`, `1/2`). Enter copies the result. The row says `Tab for more Info`. |
| **Math info** | The Tab card shows only facts: rounded value, simple fraction, percent, square root, scientific form, prime factors, number of divisors, binary and hex. |
| **Graphs** | 2D curves, 3D surfaces and implicit equations as cards in the list. Drag a 3D graph to turn it. Parameters without a value get an input box in the Tab preview. The Tab card lists the type, ranges, span, axes and assumed values in a two-column layout. |
| **Colors** | Type `#ff6347`, `rgb(255, 99, 71)`, `hsl(210, 50%, 40%)` or `hsv(...)` to see a color bar in the list. Tab lists the same color as hex, RGB, HSL, HSV and the CSS name. Enter copies hex; Ctrl+Enter copies RGB. |
| **Wikipedia** | Type a word or phrase (`tiger`, `new york`) to see a Wikipedia card in the list: title, description and the start of the article. Enter opens the article; Ctrl+Enter copies the link. |
| **Web search** | "Search the web for …" opens in your default browser with that browser's own search engine. `!bang` shortcuts work too. The Tab pane shows only the quick command hints. |
| **Entire Screen Capture** | Type `screenshot` or `screen capture` and press Enter. Celox hides, captures all screens and puts the image on the clipboard. |
| **Color picker** | Type `color picker` and press Enter. A small preview follows the mouse. Click to copy the hex color; Esc or right click cancels. |
| **Clipboard** | Search History keeps copied text, links, files and images. `history` opens it. |
| **Preview (Tab)** | Images show big, with a line above them for dimensions, megapixels and DPI; wheel zoom (1× to 6×) and drag to move. Files and folders show details and the folder size. Graphs and colors show their facts. Commands show what they do. |
| **Pinned items** | Pin files, folders and apps to show them under the empty search bar. |
| **Themes** | Raycast, Midnight, Graphite and Light. |
| **Settings** | Hotkeys, visible rows, result priority, pins, history, start with Windows, and the Everything card (`Connection to EverythingSearch by VoidTools`, Check Again). An orange warning badge sits in the top corner while Everything is not connected. |
| **Commands** | Settings, Search History, Clear History, Entire Screen Capture, Pick a Color from Screen and Quit Celox. Tab shows which command it is and what it does. |
| **Keys** | `Alt+Space` show/hide · `Tab` preview · `Enter` open or copy · `Ctrl+Enter` copy path or expression · `Ctrl+E` show in Explorer · `Esc` close or hide |

## Numbers

Sizes and speed come from the release setup and the cache limits. Values with
`≈` are estimates, not measured on this machine.

| Disk | |
| --- | --- |
| `celox.exe` | one file, ≈ 2–3 MB, no installer, no DLLs, no runtime, no WebView |
| Source | `src/` ≈ 870 KB, ≈ 22,600 lines of Rust |
| Icons | 18 SVG files, ≈ 21 KB in total, no PNG files |
| Fonts | 5 files, 199 KB (Plus Jakarta Sans 400/500/600, JetBrains Mono 400/600) |

| RAM | |
| --- | --- |
| Hidden in the tray | a few MB. History, bang list, index, icons, thumbnails, folder sizes, the graph and the window bitmap are freed; the working set is trimmed |
| Open, text results | ≈ 15–30 MB |
| Images with Tab open | up to ≈ +50 MB while 10 large preview thumbnails (1280×960) are cached; cleared when the window hides |

| Speed | |
| --- | --- |
| Results per search | 40 default (10–200 in Settings) |
| Results asked from Everything | 144 (pool before ranking) |
| Typing pause | 12 ms |
| Wikipedia | background lookup 360 ms after typing stops; a few KB of text |
| Rows shown | 5 default (3–8); more rows fill the window when the Tab pane makes it taller |
| Image decode | 2 background threads; one decode gives the 128 px row thumbnail and the large preview thumbnail; ±3 images around the selection are decoded ahead |
| Folder size | background walk, stops at 250,000 entries, 1.5 s or 8,192 folders |
| Ready state | all UI work stays on the UI thread; disk reads, image decodes, folder walks and Wikipedia lookups run on worker threads |

## How it works

```mermaid
flowchart TD
    H["Hotkey Alt+Space"] --> W["Win32 layered window with GDI+ UI"]
    W --> Q["Search box"]
    Q --> R{"Query type"}
    R -->|"files, folders, apps"| E["Everything window-message IPC"]
    R -->|"Everything missing"| F["es.exe, then Start Menu and folder index"]
    R -->|"math, graphs"| M["Math engine and 2D/3D graph renderer"]
    R -->|"color text"| C["Color parser and color bar"]
    R -->|"plain word"| WK["Wikipedia API, background WinHTTP"]
    R -->|"!bang, web"| B["Default browser"]
    R -->|"screenshot, color picker"| SC["Screen capture or floating color picker"]
    E --> P["Result pool"]
    F --> P
    WK --> P
    P --> K["Rank and filter, keep 40 rows"]
    K --> W
    M --> W
    C --> W
    W -->|"Tab"| V["Preview pane"]
    V --> T["Thumbnail worker threads"]
    V --> S["Folder size worker"]
    V --> CL["Clipboard history and image files"]
    W --> N["Tray icon, global hotkey, Run key"]
```

Celox is one Rust binary. The UI paints into one layered bitmap with GDI+
and the embedded SVG icons and fonts; no code runs outside the process except
Everything (optional), `es.exe` (optional), the default browser, the clipboard
and the Wikipedia request for a typed word. Settings, history and bangs live in
`%LOCALAPPDATA%\Celox\`. Build with `cargo build --release` (Rust stable + MSVC
on Windows).
