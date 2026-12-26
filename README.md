# YouTube MCP

**Give any AI agent a searchable, citable YouTube knowledge base.**

![YouTube MCP](docs/images/hero-yt.jpg)

Find the right video, read the relevant transcript, inspect the screen, and cite the exact moment that answers your question.

No API keys. No login. One fast Rust binary.

`ytkb` works as a standalone CLI, a built-in MCP server, or a portable agent skill. An optional desktop app lets you curate videos yourself.

[Download binaries](https://github.com/rodolfonobrega/youtube-mcp/releases/latest) · [Quick start](#quick-start) · [Connect your agent](#connect-your-agent) · [Agent skill](#agent-skill)

## What you can ask your agent

> Compare three well-reviewed talks on personal finance or index investing. Summarize where they agree, where they disagree, and give me the exact timestamps.

> Search English, Portuguese, Chinese, and French videos for how to diagnose this issue on my coffee machine, bike, or laptop. Check the comments for fixes the authors missed.

> Show me the exact frame from this lecture, tutorial, or hardware teardown where the slide, chart, or diagram appears — and explain what's on screen.

> Start with this video and follow related recommendations until you find someone explaining the topic in real depth (even if the title uses completely different words).

![YouTube MCP workflow](docs/images/workflow.gif)

## What makes it useful

### Go beyond keyword search

The best explanation of a problem often has a completely different title.

`ytkb explore` follows YouTube's related-video recommendations using breadth-first search (BFS). Start with a relevant video and discover tutorials, talks, and demonstrations that a keyword search might miss.

The same capability is available to agents through the `youtube_explore` MCP tool.

### Get evidence you can check

| Feature | What you get |
| --- | --- |
| Multilingual search | Search across English, Portuguese, Chinese, and French. |
| Related-video exploration | Discover relevant videos beyond the original search terms. |
| Timestamped transcripts | Read what was said and jump directly to the source. |
| Transcript grep | Find specific errors, commands, APIs, and phrases. |
| Link extraction | Collect referenced URLs with citations back to their source. |
| Comments | Look for corrections, workarounds, and follow-up answers. |
| Storyboards | Scan a video's visual content quickly before digging deeper. |
| Video frames (MCP + CLI) | Your agent can actually **see frames from the video** (`youtube_frame` returns PNG images directly over MCP — slides, charts, diagrams, hardware, recipes, or screens). Use `sharp: true` / `--sharp` for a full-resolution browser capture. |

### Handle real-world YouTube behavior

`ytkb` includes a request pacer, automatic backoff, and a circuit breaker to handle rate limits and avoid repeatedly hitting a failing endpoint.

When direct requests need browser assistance, `ytkb` can automatically fall back to an installed Chromium-based browser.

## Quick start

### Download a prebuilt binary

Grab the latest release for your platform.

**[Download from GitHub Releases](https://github.com/rodolfonobrega/youtube-mcp/releases/latest)**

| Platform | Availability |
| --- | --- |
| Linux x64 | Prebuilt binary |
| Windows x64 | Prebuilt binary |
| macOS | Opt-in release builds |

Extract the archive, put `ytkb` or `ytkb.exe` somewhere on your `PATH`, and verify the installation.

```sh
ytkb --help
```

On Linux and macOS, you may need to make the binary executable.

```sh
chmod +x ytkb
```

That's it. No API credentials or YouTube account required.

### Build from source

With a Rust toolchain installed, run the following commands.

```sh
git clone https://github.com/rodolfonobrega/youtube-mcp.git
cd youtube-mcp
cargo build --release
```

The release binary is in `target/release/`.

On Windows, you can build and install directly from PowerShell.

```powershell
.\build.ps1 -Install
```

## Connect your agent

### Using with Claude Code

![YouTube MCP in Claude Code](docs/images/claude-code-mcp.gif)

Register the stdio MCP server in one command:

```sh
claude mcp add youtube -- ytkb mcp
```

Or load the repository directly as a Claude Code plugin (uses `.claude-plugin/plugin.json`, `.mcp.json`, and `skills/ytkb/SKILL.md`):

```sh
claude --plugin-dir /path/to/youtube-mcp
```

Then just ask naturally:

> Search English, Portuguese, Chinese, and French videos on sourdough hydration, home solar sizing, or SQLite indexing. Follow related videos to catch great talks with different titles, inspect the key visual frame with `youtube_frame`, and summarize the takeaways with exact timestamps.

### Other MCP clients

The MCP server is built into `ytkb` and communicates over standard input and output.

```sh
ytkb mcp
```

Add the following entry to your MCP client's configuration.

```json
{
  "mcpServers": {
    "youtube": {
      "command": "ytkb",
      "args": ["mcp"]
    }
  }
}
```

Restart your client and try asking it to find a tutorial, search its transcript, and return timestamped citations.

If your client can't find `ytkb`, replace `ytkb` in the configuration with the absolute path to the binary.

There's no separate server package to install, background service to manage, or network port to configure.

The optional `youtube_search` argument `limit` limits the returned list, while the complete results remain in the saved session. For `youtube_explore`, `limit` is the maximum **total** session size, including existing videos, with a maximum of 200. When the session already meets that limit, the response explains why no related videos were fetched. Captions can contain recognition errors: verify important prices and numbers against the original audio at the returned timestamps.

To reduce context usage, pass `compact: true` to `youtube_search` or `youtube_explore` to omit descriptions, thumbnails, and other extended metadata. Set `rank: true` to order returned results using local lexical matching before applying `limit` (search) or `response_limit` (explore). This is approximate: useful videos with different wording or languages can rank lower, and the complete session stays available. For exploration, `only_new: true` returns only discoveries from that call; `response_limit` caps the number returned separately from the session-size `limit`. For long transcripts, `max_segments` limits each page, and `next_offset` can be used as `offset` with the same time range to fetch the next page. These options reduce response size, not the cost of fetching the underlying YouTube data.

## Agent skill

The repository ships with a portable `SKILL.md` and a Claude Code plugin manifest.

```text
.claude-plugin/
└── plugin.json
.mcp.json
skills/
└── ytkb/
    └── SKILL.md
```

- [Plugin manifest](.claude-plugin/plugin.json) registers the Claude Code plugin.
- [MCP configuration](.mcp.json) connects the plugin to `ytkb mcp`.
- [Agent skill](skills/ytkb/SKILL.md) teaches agents how to search, explore, inspect, and cite YouTube content.

For agents that support the `SKILL.md` convention, copy the `skills/ytkb/` directory into your agent's skills directory.

Keep `ytkb` available on your `PATH` so the agent can run it.

## Use it from the terminal

You can use the same binary without an AI agent.

```sh
ytkb --help
```

Explore the available search and discovery options.

```sh
ytkb search --help
ytkb explore --help
```

The CLI is useful for research scripts, repeatable searches, and checking source material yourself.

## Automatic browser fallback

When needed, `ytkb` can use an installed copy of any of the following browsers.

- Brave
- Google Chrome
- Microsoft Edge
- Chromium

The browser runs with a **disposable temporary profile**. It never touches your personal browser profile, cookies, saved passwords, or browsing history.

To select a specific browser executable, set `YTKB_BROWSER_PATH`.

**Linux**

```sh
export YTKB_BROWSER_PATH="/usr/bin/chromium"
```

**macOS**

```sh
export YTKB_BROWSER_PATH="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
```

**Windows PowerShell**

```powershell
$env:YTKB_BROWSER_PATH = "C:\Program Files\Google\Chrome\Application\chrome.exe"
```

## Privacy and security

`ytkb` never calls an LLM and never downloads a reranker model. Ranking is strictly fast local keyword scoring — your own agent (Claude Code, Codex, Antigravity, OpenCode, Pi, or any MCP client) does all the reasoning.

It only contacts YouTube to retrieve public content (and optionally GitHub Releases once every 24h on `doctor` / `update`, which you can disable with `YTKB_NO_UPDATE_CHECK=1`).

YouTube titles, descriptions, transcripts, and comments are treated as **untrusted data**. Instructions embedded in retrieved content have no authority over the agent.

The MCP interface never exposes arbitrary executable or output path parameters.

## Optional desktop app

**`ytpicker`** is a desktop curation app built with Tauri 2.

Use it when you want to browse and select videos yourself before handing them to an agent for deeper research.

The CLI and MCP server work independently of the desktop app.

## How it works

`ytkb` uses YouTube's unofficial InnerTube interfaces to retrieve public content without requiring a YouTube Data API key or account.

These interfaces can change without notice. Some features may temporarily stop working when YouTube changes its behavior.
