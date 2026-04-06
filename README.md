# Open Notebook Desktop

## macOS packaging

Build a local macOS app bundle with:

```sh
./scripts/package-macos-app.sh
```

The script creates `dist/Open Notebook.app`. Install it locally with:

```sh
cp -R "dist/Open Notebook.app" /Applications/
```

On first launch, the app still downloads Python, Node.js, SurrealDB, and the Open Notebook source into the user app-data directory. The `.app` bundle itself stays thin.
