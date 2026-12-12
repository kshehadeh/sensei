# sensei-docs

The documentation site for `sensei`, built with Next.js as a static export and
deployed to Vercel as the `sensei-docs` project.

```sh
bun install
bun run dev      # http://localhost:3000
bun run build    # static output in out/
```

Pages live in `app/`. The home page covers install. Recording, secret
storage, notes, and agent memory each have their own page. The terminal theme is in `app/globals.css`.

Screenshots in `public/` are frames of the real workspace. Regenerate them
from the repository root when those screens change:

```sh
cargo run --bin sensei-screenshots --features screenshots -- docs/public
```

The generator uses fixture data only. It does not read your catalog, Keychain,
1Password vault, or Notion workspace.

## Deploying

The Vercel project `sensei-docs` uses this folder as its **Root Directory**
(`docs`). Install and build commands come from `vercel.json`. The public site
is [sensei.iwonderdesigns.com](https://sensei.iwonderdesigns.com). `*.vercel.app`
URLs stay behind the team login.
