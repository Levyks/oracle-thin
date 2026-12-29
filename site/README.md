# The oracle-thin website

Astro and plain CSS, in the style of the websites of [Queria](https://levyks.github.io/queria/) and
[TrixDB](https://levyks.github.io/trixdb/).

```powershell
npm install
npm run dev      # http://localhost:4323
npm run build    # dist/; SITE_BASE=/oracle-thin for a sub-path
npm run check    # follows every link of dist/, opens every page in Chrome or Edge, and
                 # tries the examples of the home page
```

- Guides are read from `../docs`. `src/data/guides.ts` has their order.
- The examples of the home page are in `../docs/samples.rs`, and what they print in
  `../docs/recorded`. After changing one, record them again on Oracle 23:
  `RECORD=1 cargo test --all-features --test samples`.
- `src/data/measures.ts` has the numbers of `cargo run --release` in `../bench`.

`cargo test` compiles the examples in the guides. `.github/workflows/site.yml` builds and checks the
site for every change, and publishes it from the main branch.
