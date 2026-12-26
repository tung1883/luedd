# Browser extension: behaviour specification

Purpose: the base for rewriting the parts of the extension that derive from XDM (GPL-3.0). It describes what the extension must do, not how the current code does it. New code must be written from this document, with its own structure and names.

## Scope

| Rewrite | Keep (no overlap found with XDM) |
|---|---|
| background entry, app connection, logging, request detection, background logic, popup | `content-ig.js`, `content-magnet.js`, `content-bar.js`, `ig-hook.js`, `docs-adapters.js` |
| `styles.css`, the offline page, icons if they came from XDM | |

Delete: `register.html`, `register.js`, `xdm-logo-orange.png`, `disabled.html` (no page or script was found opening them; confirm during testing).

## 1. Talking to the app

- Base address `http://127.0.0.1:8597`. Requests are POST with a JSON body, except `GET /sync`.
- Read the app state at startup and then about every 5 seconds. A service worker can be suspended, so the schedule must use `chrome.alarms`.
- A failed request means "disconnected"; a successful one means "connected". A response that is not JSON must not throw.

### `/sync` response
`enabled`, `fileExts`, `blockedHosts`, `tabsWatcher`, `videoList`, `requestFileExts`, `matchingHosts`, `mediaTypes`, `pageHosts`, `serverBuild`, `providers`, optional `igScroll` (user name) and `igCapture` (page addresses). Confirm the full list against `SyncResponse` in `crates/luedd-ipc/src/server.rs`.

### Endpoints used
| Endpoint | Body | Reply used |
|---|---|---|
| `/download` | url, cookie, requestHeaders, responseHeaders, filename, fileSize, mimeType | none |
| `/media` | url, file, requestHeaders, responseHeaders, cookie, method, userAgent, tabUrl, tabId (string) | none |
| `/page` | url, title or null, cookie | none |
| `/tab-update` | tabUrl, tabTitle | none |
| `/vid` | vid, optional quality | `vidQueued` |
| `/probe-quality` | vid | `qualityVariants` (`label`, `variant_key`) |
| `/preview` | vid | `previewDataUrl`, `previewKind` |
| `/clear` | empty | none |
| `/ig/post` | id (shortcode) | `items` (`media_url`, `thumb_url`, `is_video`) |
| `/ig/queue` | url, and post or user | `queued` |
| `/ig/profile` | username | `header.profile_pic_url` |
| `/ig/archive` | username, action (`recent` or `all`) | `error` on failure |
| `/ig/cookie` | cookie, ua | none |
| `/ig/capture` | url, media | `ok` |
| `/ig/pagethumb` | url, data, thumb_url, square, alias, private | `ok` |
| `/ig/profilemeta` | payload from the content script | none |
| `/ig/json` | json | none |
| `/json/catch` | url, cookie | none |
| `/json/open` | url, cookie | `ok` |
| `/json/scan` | url, cookie | `ok`, `assets` (`url`, `name`, `folder`, `duplicate`) |
| `/json/queue` | assets (url, name, folder), root, source, cookie | `queued`, `error` |
| `/docs/begin` | site, title, url | passed to the content script |
| `/docs/page` | id, n, data (JPEG, base64) | `ok` |
| `/docs/file` | site, title, url, data (PDF, base64) | `ok` |
| `/docs/finish` | id | passed to the content script |
| `/docs/abort` | id | none |

## 2. On and off

- Monitoring is active only when the app is connected, reports `enabled`, and the user has not switched the extension off.
- The user's switch is stored and survives restarts.
- Observe network requests only while monitoring is active.
- Toolbar icon: colour when active, mono otherwise. Badge: number of detections, empty for zero.
- Popup: the list page when connected, or when disconnected but detections exist; otherwise the offline page.

## 3. Detecting media from network traffic

- Observe HTTP and HTTPS. Keep the request headers until the response headers arrive; GET only, except for hosts in `matchingHosts`. Bound the pending set (about 1000 entries, 60 seconds).
- Never report: blocked hosts; stream segments (`.ts`, `.m4s`, or paths like `segment-12`, `chunk_3`, `frag4`); `video/mp2t` or `application/octet-stream` responses whose path contains digits (these are still checked for disguised playlists). Paths ending in `.m3u8` or `.mpd` are never treated as segments.
- Always report playlist content types (HLS, DASH, Smooth Streaming).
- Otherwise report when any of these match: media extension (`requestFileExts` from the app, with a built-in default list), configured URL patterns, media content type, download extension in the path or in `Content-Disposition`, or a matching host.
- Skip images smaller than 20,000 bytes when the length is known.
- Disguised playlists: for unmatched 200/206 responses typed as image, plain text, octet-stream or untyped, with length between 7 bytes and 256 KiB if known, read the first 512 bytes with a range request and the browser's credentials. `#EXTM3U` means HLS; an `<MPD` tag means DASH. At most 2 at a time, 5 second limit, each address once (bounded memory).
- A report carries the tab's title and address if the tab still exists, request and response headers (name to list of values), and the cookies for the media address from the cookie store.

## 4. The detection list

- Add each new address once, with a temporary local id, at most 300. Merge with the app's list on every sync; the app's entries win.
- Send each detection to `/media`. Resend unconfirmed ones on later syncs, at most 5 per sync, keeping at most 200 pending.
- Remember up to 30 media entries per tab for the on-page button, with a kind: stream, video, audio, image or other. Tell the tab when its list changes. Forget on navigation or tab close.

## 5. Page detections (`pageHosts`)

- On these hosts offer the page itself instead of its individual media requests.
- Triggers: tab updates, history changes, navigation commits, and a scan of open tabs after sync. Wait about 1.5 seconds so the page settles.
- Normalise the address: no fragment, no trailing slash, drop tracking and view parameters (`img_index`, `igsh`, `igshid`, `hl`, `si`, `feature`, `utm_*`, `fbclid`, `ref_src`, `ref_url`, `__*`, `source`, `_r`); keep identifying ones such as YouTube's `v`.
- Skip non-web addresses, `/results`, `/search` and bare home pages.
- Send `/page` once per address (bounded to about 300). Treat very short, address-like or site-name titles as generic: send null, retry every 2 seconds up to 8 times, and send again when a real title appears. Allow a page again after it leaves the list.
- For Instagram posts and reels, ask the content script to capture the media data.
- Send `/tab-update` on title changes for tabs matching `tabsWatcher`.

## 6. Browser downloads and context menu

- Chrome: when a download's file extension is in `fileExts` and its host is not blocked, cancel and erase it in the browser and send `/download` with cookies, user agent, referrer, size and type. Firefox lacks the filename event: skip this there.
- Image context menu "Download Image with Lüdd": use the image address, else the link, else the page.

## 7. Messages from content scripts and popup

| Type | Behaviour | Reply |
|---|---|---|
| `stat` | sync now | enabled, appEnabled, connected, list |
| `cmd` | set the user's switch | none |
| `vid`, `probe-quality`, `preview`, `clear` | forward to the app | success, variants, previewDataUrl |
| `bar-query` | media for the sender's tab, page item first on page hosts | items, enabled |
| `bar-download` | queue by address; sync first if the app does not know it; register a feed permalink as a page and wait up to about 2 seconds. With `slide`, see 8 | ok |
| `bar-probe` | qualities for an address | variants |
| `magnet` | add and send, even when monitoring is off, unless the user switched the extension off. Name from `dn`, else shortened info hash | ok |
| `json-seen` | `/json/catch` with cookies | none |
| `json-action` | `review` opens; otherwise scan, drop duplicates, queue in batches of 5000 under a folder named after the JSON file | ok |
| `docs-begin`, `docs-finish`, `docs-abort` | forward | app reply |
| `docs-page` | take the data or fetch with credentials, convert to JPEG on a white background (quality 0.95) | ok |
| `docs-print` | Chrome only: print the tab to an A4 PDF through the debugger, screen styles, no margins; always detach | ok, or fallback |
| `ig-profile` | `pic`, `recent`, `all` | ok |
| `ig-page-thumb`, `ig-capture` | forward | ok |
| `ig-profile-meta`, `ig-feed-item` | forward or detect, only while monitoring | none |
| `ig-json` | forward, only while monitoring. The page keeps the data and sends it again until `ok` | ok, reels; or waiting |
| `ig-ready` | whether `ig-json` would be forwarded now | ok |

The background also sends tabs: `bar-changed`, `ig-capture-req` (url), `ig-autoscroll`, `ig-ping`.

## 8. Instagram jobs

- Carousel slide: fetch the post's items, find the hovered slide by file name (using neighbouring slides and their offsets), or take the only video; queue that one file.
- Session: when a `sessionid` cookie exists, send `/ig/cookie` at most once a minute.
- `igScroll`: use an open profile tab whose script answers `ig-ping`, else open a small unfocused popup window. Send `ig-autoscroll` about every 4 seconds while the app still asks, at most 15 minutes. Close only what was opened.
- `igCapture`: for `https://www.instagram.com/` addresses, reuse a live tab or open an inactive one, request capture about every 5 seconds, at most 40 seconds, at most 3 pages at once. All frames of one story count as the same page. If a reused tab cannot supply it, open an inactive one. Close only what was opened.
- Stories and highlights: the page keeps the reels it received (20 minutes) and hands them over again when asked; without one it fetches the story page again, at most once a minute.

## 9. Popup

- Header with refresh. Banners for "app unreachable" and "app monitoring off"; the list stays visible. The switch is disabled in both cases.
- Search over title, details, address and page (all words must match). Filters: type (all, video including streams, image, audio, HLS, DASH, document) and hide-words, with a shown/hidden count and reset.
- Row: preview thumbnail loaded when visible and cached (click opens the address), title, details, Add button with success, failure and app-not-running feedback.
- Expanded row: page and full address (middle shortened, double-click copies), quality choices fetched once.
- Footer: clear all, a hint about other formats, monitoring switch, on-page button mode (`barMode`: video, all, off).
- Never insert page-controlled text as HTML.

## 10. Acceptance test (Chrome and Firefox)

1. Connect, disconnect and reconnect the app; check icon, badge and popup.
2. Direct file download takeover (Chrome).
3. HLS stream, DASH stream, disguised playlist, MP4.
4. YouTube page detection with the correct title; choose a quality.
5. Instagram: post, reel, carousel slide, profile picture, recent archive.
6. Magnet link with monitoring off.
7. JSON document: review and download.
8. Docs capture on one supported site, and print to PDF.
9. Image context menu. Filters and search in the popup.

## Independence

The author of this specification has read the current code, so a rewrite from it is not a strict clean room. To keep distance: write new files without opening the old ones, use a different module layout and names, then compare line overlap with XDM again.
