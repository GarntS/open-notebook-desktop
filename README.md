# Open Notebook Desktop
**Fair Warning: This project is not production-ready, whatsoever. For more info on specifically why, please read the section titled [A Quick Note on LLMs](#a-quick-note-on-llms).**

`open-notebook-desktop` is a native desktop wrapper for [Open Notebook](https://github.com/lfnovo/open-notebook).

I really like Open Notebook, but it's clearly packaged to be run as a server.
This is a totally reasonable design choice given that it's meant as an OSS 
implementation of NotebookLM, but for the way I use it, I wanted to be able to 
run it locally, as I would any other desktop app. The goal of this project was
simple: run Open Notebook like a normal desktop app instead of having to deal with Docker or Python/Node/SurrealDB first.

### A Quick Note on LLMs
The extreme majority of this project was built using a combination of 
locally-hosted and frontier lab coding agents. I used spec-driven design to
try and help constrain those coding agents to produce a decent design, but
**this project is designed to build myself a quick-and-dirty tool, not anything
 production-ready.**

I don't like LLMs. As a class, I think they represent more of a potential threat
to society than they do a benefit. However, as a tool, they exist, and provide
a clear advantage in the speed at which developers can build out projects,
assuming the developer understands how to use them as a tool. That means I have
to learn to use them to remain competitive.

With that said, I think that anyone who vomits LLM-generated code on the 
internet has a responsibility to own that code themselves. I wouldn't consider
this codebase particularly well-designed. I put in a lot of thinking into the
overall design and specs for this project, and I've read through the generated
code manually. I didn't spend a lot of time on fixes, and as such, the quality
of the code is not that great.

**TL;DR - It's not totally vibe-coded, but this project is deliberately not a 
masterpiece.**

## Project design
This project is a single Rust binary that:

- Downloads its own managed runtimes on first launch (Python, NodeJS, and 
SurrealDB).
- Downloads the upstream Open Notebook source into an app-local directory
- Creates and manages the app's `.env` file
- Starts the database, API server, worker, and frontend in the right order
- Waits for each service to become healthy before opening the UI
- Hosts the frontend in a native webview window
- Shuts everything down when the window closes

In other words, the app is basically a small process manager with a window attached to it.

### Overall structure
- The launcher is written in Rust.
- The actual application UI and backend logic come from the upstream Open Notebook project.
- On first run, the launcher bootstraps a fully app-local environment under the user's app-data directory.
- On later runs, it just starts the managed services and opens the local frontend.

### Managed services
The launcher manages exactly four child processes:

1. SurrealDB
2. the Open Notebook API server
3. the Open Notebook background worker; and
4. the Open Notebook frontend.

Startup is gated. If one layer fails, the app stops and shows the error instead of pretending everything is fine.

### Cached File layout
All persistent state lives in the platform app-data directory, not in the repo and not in your system PATH.

Typical layout:

```text
open-notebook-desktop/
├── runtimes/
│   ├── python/
│   ├── node/
│   ├── surreal/
│   └── .version
├── source/
│   └── open-notebook/
├── config/
│   └── .env
├── data/
│   ├── notebook_data/
│   └── surreal_data/
└── logs/
    ├── surrealdb.log
    ├── api.log
    ├── worker.log
    └── frontend.log
```

## First-run behavior

The first launch is the expensive one.

It downloads runtimes, syncs Python dependencies, installs frontend dependencies, and builds the frontend. That can take a while, especially on slower connections or machines. After that, normal startup is much faster.

The launcher shows a splash screen with progress and will surface log output if a step fails.

## Building from source

The produced binary is the launcher itself. The only build requirement is a normal Rust toolchain. Then, build using `cargo build`.

### macOS packaging

I've included a script to build a local macOS app bundle. The script is located at `scripts/package-macos-app.sh`. The script isn't fancy and doesn't do code-signing or anything. The resulting app just runs the binary, and doesn't move the paths to which runtime dependencies will be downloaded to.

## A quick note on scope

This project does **not** reimplement Open Notebook.

It packages the upstream project and handles the ugly desktop-distribution parts around it:

- runtime bootstrapping
- process supervision
- local config initialization
- native window/webview hosting
- clean shutdown

That is the whole job.

## Etymology

I always include an etymology section explaining the project name. Usually, I do the [XKCD](https://xkcd.com/910/) thing when naming projects and try to name it something clever. This was a tiny project, and I didn't want to disrespect
the Open Notebook team, so we went low-tech on the name.
