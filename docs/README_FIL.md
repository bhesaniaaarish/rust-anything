<p align="center">
  <a href="https://rustanything.ai/">
    <img src="assets/logo.png" width="140" height="140" alt="Alimango ng Rust Anything">
  </a>
</p>

<h1 align="center">Rust Anything</h1>

<p align="center">
<a href="https://crates.io/crates/rust-anything"><img src="https://img.shields.io/crates/v/rust-anything?style=flat&colorA=111111&colorB=b34a1a&label=crates.io" alt="bersyon sa crates.io"></a>
<a href="https://www.npmjs.com/package/rust-anything"><img src="https://img.shields.io/npm/v/rust-anything?style=flat&colorA=111111&colorB=b34a1a&label=npm" alt="bersyon sa npm"></a>
<a href="https://github.com/erkamyaman/rust-anything/stargazers"><img src="https://img.shields.io/github/stars/erkamyaman/rust-anything?style=flat&colorA=111111&colorB=b34a1a&label=stars" alt="GitHub stars"></a>
<a href="https://discord.gg/FXhUEA8eBR"><img src="https://img.shields.io/badge/discord-join-111111?style=flat&colorA=111111&colorB=b34a1a" alt="sumali sa Discord"></a>
<a href="https://github.com/erkamyaman/rust-anything#license"><img src="https://img.shields.io/badge/license-MIT-111111?style=flat&colorA=111111&colorB=b34a1a" alt="lisensyang MIT"></a><br>
<a href="https://rustanything.ai/"><img src="https://img.shields.io/endpoint?url=https%3A%2F%2Frustanything.ai%2Fbadge-downloads.json&style=flat" alt="kabuuang downloads"></a>
</p>

<p align="center">
I-port ang iyong app sa Rust gamit ang coding agent mo, at patunayang pareho pa rin ang kilos nito. Libre at open source, tumatakbo sa sarili mong makina, at hindi nangangailangan ng account.
</p>

<p align="center">
<a href="https://trendshift.io/repositories/363468" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/trendshift/repositories/363468/daily?language=Rust" alt="Rust Anything sa Trendshift" width="250" height="55"/></a>
<a href="https://trendshift.io/repositories/363468" target="_blank" rel="noopener noreferrer"><img src="https://trendshift.io/api/badge/trendshift/repositories/363468/weekly?language=Rust" alt="Rust Anything sa Trendshift" width="250" height="55"/></a>
</p>

<p align="center"><b>Dokumentasyon:</b> <a href="https://rustanything.ai/">https://rustanything.ai/</a></p>

<p align="center"><a href="translations.md">🌐 Iba pang mga wika</a></p>

<p align="center"><sub>Ang saling ito ay pinananatili ng komunidad at maaaring hindi pa updated gaya ng <a href="../README.md">README sa English</a>.</sub></p>

## Mga Sponsor

<p align="center">Ginawa sa Türkiye 🇹🇷 ni <a href="https://github.com/erkamyaman">erKam Yaman</a><br>
X: <a href="https://x.com/RustAnything">@RustAnything</a> · <a href="https://x.com/erkamyaman_ng">@erkamyaman_ng</a><br>
Libre at open source ang Rust Anything. Kung nakakatulong ito sa trabaho mo, makakatulong ang sponsorship mo para magpatuloy ang development.</p>

<p align="center"><sub><b>Walang Rust Anything coin o token.</b> Hindi konektado sa proyektong ito ang sinumang nag-aalok o nagbebenta nito. Mag-ingat sa anumang kahina-hinalang gumagamit ng pangalang ito.</sub></p>

<p align="center">
  <a href="https://coderabbit.link/er-kam">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="assets/sponsors/company-dark.svg">
      <img src="assets/sponsors/company-light.svg" width="800" alt="Company sponsor: CodeRabbit">
    </picture>
  </a>
</p>

<p align="center">
  <a href="https://contextmode.ai">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="assets/sponsors/partner-dark.svg">
      <img src="assets/sponsors/partner-light.svg" width="800" alt="Partner: Context Mode">
    </picture>
  </a>
</p>

<p align="center">
  <a href="https://www.atakdomain.com/">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="assets/sponsors/domain-dark.svg">
      <img src="assets/sponsors/domain-light.svg" width="800" alt="Domain sponsor: Atak Domain">
    </picture>
  </a>
</p>

<p align="center">
  <a href="https://github.com/sponsors/erkamyaman">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="assets/sponsors/sponsors-dark.svg">
      <img src="assets/sponsors/sponsors-light.svg" width="800" alt="Sponsors: Santosh Yadav, Hakan Soytürk, Ali Yilmaz, Ashley Hunter, Fatih Uzuntaş, bugrcvi, starwish.ing, omerrgoren">
    </picture>
  </a>
</p>

<p align="center">
  <a href="https://github.com/sponsors/erkamyaman"><img src="https://img.shields.io/badge/Become_a_sponsor-%E2%9D%A4-db61a2?style=for-the-badge&logo=githubsponsors&logoColor=white" alt="Become a sponsor"></a>
  <a href="https://buymeacoffee.com/erkamyaman"><img src="https://img.shields.io/badge/Buy_me_a_coffee-%E2%98%95-FFDD00?style=for-the-badge&logo=buymeacoffee&logoColor=black" alt="Buy me a coffee"></a>
</p>

<p align="center">Sponsorship bilang kumpanya, o iba pa? <a href="mailto:hello@rustanything.ai">hello@rustanything.ai</a></p>

## Mabilis na Pagsisimula

Ilagay ito sa coding agent mo:

```text
Install Rust Anything with npm i -g rust-anything, then run rust-anything setup. Run rust-anything go -- <slow command of this app> and finish the port until rust-anything gate passes.
```

O ikaw mismo ang mag-install:

```sh
cargo install rust-anything   # o: npm install -g rust-anything
rust-anything setup           # idagdag sa Claude Code, Codex, Cursor, Gemini CLI at OpenCode
rust-anything doctor          # suriin ang mga runtime na kailangan ng original app
```

O gumamit ng package manager:

```sh
brew install erkamyaman/tap/rust-anything                              # macOS, Linux
scoop bucket add erkamyaman https://github.com/erkamyaman/scoop-bucket  # Windows
scoop install erkamyaman/rust-anything
sudo apt install ./rust-anything_*_amd64.deb                           # Debian, Ubuntu
nix run github:erkamyaman/rust-anything                                # Nix
```

**Para sa mga agent:** basahin ang [rustanything.ai/llms.txt](https://rustanything.ai/llms.txt) para sa installation steps, lahat ng command, at buong workflow ng pag-port.

> [!WARNING]
> Pinapatakbo ng recording ang totoong code ng original app. Gumamit ng kopya ng proyekto at ikonekta ang server sa test database.
> Pinapatakbo ng `record --sandbox` at `app record --sandbox` ang code nang walang network access, read-only ang repository, at may CPU limit (sandbox-exec sa macOS at bubblewrap sa Linux). Walang memory limit sa macOS, at hindi pa nasusubukan ang Linux path (tingnan ang [STATUS.md](STATUS.md)).

## Paano Ito Gumagana

**Ano ang ibig sabihin ng tapos na?** Ang aktuwal na behavior, hindi lang ang tests mo. Pinapatakbo ng `record` ang original gamit ang mga generated at ibinigay na input, at sine-save ang ibinabalik, errors, at output ng bawat tawag. Tapos lang ang port kapag pumasa ang `gate`: tugma ang bawat recorded case (kasama ang error types), at pumasa rin ang fmt, clippy, `cargo test`, `unsafe` check, stub check, at check laban sa mga sagot na kinopya lang sa port. Hindi ikinukumpara bilang default ang error messages. Gamitin ang `record --messages` para ikumpara ang mga ito sa mga susunod na `diff` at `gate`.

**Hindi ito proof.** Sinusuri ng Rust Anything na tugma ang port sa orihinal na programa sa mga case na pinatakbo nito. Ang [Anneal](https://github.com/google/anneal) naman ay nagpapatunay ng Rust code laban sa isang spec, gaya ng walang undefined behavior ang `unsafe` code. Puwedeng magkaroon ng dalawa ang port na may `unsafe`: kapag naka-install ang Anneal, pinapatakbo ito ng `gate` at nagpi-print ng linyang `anneal`.

**Piliin ang Python interpreter.** Itakda ang `RUST_ANYTHING_PYTHON` sa Python executable ng iyong virtual environment. Iyon ang interpreter na gagamitin sa pag-record, pag-diff, `gate`, pag-build at pag-enable ng Python. Ipinapakita ng `doctor` ang napiling executable. Sa `record --from-tests`, tumatakbo pa rin nang ayon sa ibinigay mo ang test command pagkatapos ng `--`.

**Nagiging test cases ang sarili mong tests.** Pinapatakbo ng `record --from-tests -- npx jest` (o `pytest`) ang test suite ng original at nire-record ang mga tawag nito sa unit. Puwedeng gamitin ang `--pin-clock` para pareho ang oras at random values sa magkabilang panig.

**Buong app: CLI at servers.** Nire-record ng `app record` ang CLI (exit code, stdout, stderr at mga file na isinulat) o, gamit ang `--http`, ang mga sagot ng server sa bawat request. Gumagawa ang `app front-door` ng `rust/app`, isang Rust binary na hahawak sa entry point at magpapasa sa original ng mga bahaging hindi pa naipo-port. Isa-isang inililipat ng `app wire` ang mga unit. Kailangang manatiling 100% ang `app replay` habang bumababa sa zero ang fallback rate. Iniiwan ng `app lift` ang isang purong Rust app.

**Kasama sa pagsusuri ang side effects.** Dapat bumagsak ang port kung nakalimutan nitong magpadala ng webhook o email. Itinuturo ng `app record --effects http,smtp` (o `--effect-env WEBHOOK_URL=http-url`) ang app sa mga lokal na test stand-in na nagre-record ng bawat outgoing request at email. Nire-record naman ng `--db-dump "sqlite3 app.db .dump"` ang database pagkatapos ng bawat request. Tinitiyak ng replay na pareho ang ginagawa ng port.

**Ano ang kailangang maipasa bago ang `app lift`?** Inililista ng `rust-anything obligations <repo>` ang mga kakayahan ng original (exports, commands, flags, routes, environment variables, at mga sinasadyang error). Iniuugnay ng `--evidence` ang bawat item sa recorded cases na sumasaklaw rito. Ipinapakita ng `obligations --check` kung ano pa ang humahadlang sa `app lift`. Tao pa rin ang magpapatunay (`obligations attest`) o magbibigay ng dahilan para hindi isama ang item (`obligations waive`); nire-record bilang ADR ang bawat desisyon.

**Nagbabago pa ba ang original?** Muling pinapatakbo ng `app drift` ang original laban sa recording nito at inililista ang mga sagot na nagbago. Pinapatakbo naman ng [GitHub Action](install.md#in-ci) ang `gate` sa bawat push.

**Ikaw ang nagpapasya.** Kapag itinama mo ang behavior ng port, itinatago ito ng `rules --add "<rule>"` at isinasama sa mga susunod na prompt ng agent. Nasa `<repo>/rust/` ang lahat ng ginagawa ng rust-anything.

**Ulat o migration — ikaw ang pipili.** Ulat lang ang ginagawa ng `analyze` at `profile`: nagbibigay ang mga ito ng naka-rank na plano kung ano ang dapat i-port at kung aling bahagi ang mabigat sa aktuwal na workload. Hindi kailangan ng model para sa plano. Nagmi-migrate naman ng isang unit ang `go`: gumagawa ito ng bridge para sa pinakamabigat na function, nagre-record, ipinapasa ang port sa agent, nagbu-build, nagdi-diff at nagpapatakbo ng gate. I-a-activate lang ito kapag tugma ang lahat. Kailangan ng `go` ang `profile`, kaya gumagana ito sa TS/JS, Python, Go, Ruby at Java. Para sa PowerShell, manu-manong patakbuhin ang `bridge`, `record`, `diff`, `gate` at `enable`.

**Gaano katagal ang isang run?** Isang unit ang ini-port ng bawat `go` run, na may hanggang `--rounds` na agent turns (3 bilang default): isang turn para sa port at kasunod na turn para sa bawat diff o gate na pumalya. Isang run naman bawat unit ang buong app, kaya puwede kang huminto pagkatapos ng alinman dito.

**Murang model para sa plano, mas mahusay na model para sa port.** Hindi kailangan ng model para gumawa ng plano. Para sa pag-port, ipasa ang anumang agent command: `rust-anything go --agent "claude --model <model>" -- <workload>`.

**Mga agent.** Idinadagdag ng `rust-anything setup` ang Rust Anything sa Claude Code, Codex, Cursor, Gemini CLI at OpenCode. Puwede ring patakbuhin ng ibang MCP client ang `rust-anything mcp`. Maaari ring i-install nang hiwalay ang skill gamit ang `npx skills add erkamyaman/rust-anything` (tingnan ang [installation guide](install.md)).

## Paano ito ginawa ng Shopify

Isinulat muli ng Shopify ang Storefront Renderer nito mula Ruby papuntang Rust sa loob ng mga 90 araw, sakto para sa Black Friday. Mga agent ang sumulat ng Rust, at ang mga naka-save na halimbawa ng behavior ng Ruby (tinatawag nilang specs) ang humatol sa bawat pagbabago: [90 days to Black Friday](https://shopify.engineering/rust) (Logan Martel, Disyembre 2026). Ayon sa mga numero ng artikulo:

- 20 specs ang pumasa sa unang araw, at higit sa 34,000 sa dulo;
- halos 20,000 PR ang na-merge bago ang Black Friday;
- kalahati ng CPU at kalahati ng median response time ng Ruby, at bumaba nang 48% ang median server response time;
- mga 350 bilyong request sa limang araw ng Black Friday at Cyber Monday, nang walang kahit isang incident.

Hindi ginamit ng Shopify ang Rust Anything. Pareho ang approach, naka-package para sa app mo: ang recorded cases ang specs, hinahatulan ng `diff`, `gate` at `app replay` ang bawat pagbabago nang lokal, hinahanap ng `fuzz --keep`, `shadow` at `app shadow --keep` ang cases na walang sumulat, at inililipat ng front door ang isang unit sa bawat pagkakataon, may kill switch. Ang itinuturo ng kanilang write-up at kung aling command ang gumagawa ng bawat bahagi: [porting guide](porting-guide.md) at [rollout](rollout.md).

## Mga Wika

| Wika | Status | Sinubukan sa |
| --- | --- | --- |
| TypeScript/JavaScript | Verified | ESLint, Prettier, json-server, Fuse.js, vercel/ms, Maskito |
| Python | Verified | CPython `colorsys` (2,400/2,400 cases) |
| Go | Verified | Go `path` (2,642/2,642) |
| Ruby | Verified | `shellwords` ng Ruby 3.3 (1,617/1,617) |
| Java | Verified | JDK 21 facade (4,492/4,492) |
| C | Verified | ffmpeg libavutil, glibc |
| C# | Verified | Google.Protobuf (2,941/2,941) |
| PHP | Verified | PEAR `XML_Util` (1,838/1,838) |
| Kotlin | Tested | fixtures ng repository na ito |
| PowerShell | Tested | fixtures ng repository na ito |
| Swift | Tested | fixtures ng repository na ito |

Ang **Verified** ay nangangahulugang na-port nang end-to-end sa totoong code na ginawa ng ibang tao. Ang **Tested** ay nangangahulugang saklaw ito ng tests ng repository gamit ang fixtures. Tingnan ang [STATUS.md](STATUS.md) para sa bawat run at detalye ng pagsusuri.

## Mga Command

| Command | Gamit |
| --- | --- |
| `rust-anything go -- <workload>` | I-profile, i-bridge ang pinakamabigat na function, i-record, ipasa sa agent, i-gate at i-activate |
| `rust-anything analyze <repo>` | Naka-rank na migration plan: units, readiness, risks at dependencies |
| `rust-anything profile <repo> -- <workload>` | Tukuyin ang mabibigat na bahagi sa aktuwal na workload |
| `rust-anything bridge <repo> <unit>` | Gumawa ng Rust crate at bindings para sa isang unit |
| `rust-anything record <crate>` | I-record ang ibinabalik, errors at output ng original |
| `rust-anything explore <crate>` | I-explore ang states na naaabot ng isang class |
| `rust-anything diff <crate>` | I-replay ang bawat recorded case laban sa Rust module |
| `rust-anything bench <crate>` | Sukatin ang performance ng original at Rust |
| `rust-anything fuzz <crate>` | Subukan ang parehong panig gamit ang mga bagong input |
| `rust-anything gate <crate>` | Suriin kung pasado na ang port |
| `rust-anything selftest` | Tiyaking tinatanggihan ng diff at gate ang mga maling port |
| `rust-anything enable` / `disable <crate>` | Ilipat ang callers sa Rust o ibalik sa original |
| `rust-anything report <crate>` | Gumawa ng `REPORT.md` at card para sa pull request |
| `rust-anything app record` / `front-door` / `wire` / `replay` / `lift` / `drift` | I-port ang buong CLI o server |
| `rust-anything obligations <repo>` | Ilista ang capabilities ng original at mga humahadlang sa lift |
| `rust-anything result <id>` | Basahin ang bahagi ng malaking result |
| `rust-anything rules <repo> --add "<rule>"` | Itago ang behavior rule para sa mga susunod na port |
| `rust-anything map <repo>` | Ipakita ang units, crate, cases at huling diff |
| `rust-anything cases <crate>` | Bawat function: mga case, bahaging nag-throw ng error, pinakamadalas na error; idinadagdag ng `--stats` ang uri ng value bawat argument at resulta; inililista ng `--minimize` ang mga case na walang bagong idinadagdag |
| `rust-anything log <repo>` | Ipakita ang mga activation, wire, lift at gate result |
| `rust-anything setup` / `doctor` / `mcp` | I-set up para sa agents, suriin ang runtimes at patakbuhin ang MCP server |

## Seguridad at Privacy

Pinapatakbo ng recording ang aktuwal na code ng original. Magtrabaho sa kopya at gumamit ng test database para sa server. Pinapatakbo ng `record --sandbox` at `app record --sandbox` ang code nang walang network, read-only ang source tree at may CPU limit. Walang memory limit sa macOS, at hindi pa nasusubukan ang Linux path (tingnan ang [STATUS](STATUS.md)).

Sa sarili mong makina tumatakbo ang rust-anything. Hindi ipinapadala ng CLI, MCP server o skill ang code, recordings o results mo sa ibang lugar; wala ring telemetry at hindi kailangan ng account. Ang network access ay para lang sa mga tool na ikaw o ang agent mo ang nagpapatakbo, gaya ng Cargo, package managers at RustSec database kapag nagpapatakbo ang `gate` ng `cargo deny` o `cargo audit`. Basahin ang [Privacy](privacy.md) para sa detalye.

## Konsultasyon

Nagpaplano ka bang maglipat ng codebase sa Rust? Nag-aalok ang may-akda ng konsultasyon para sa Rust migrations: [hello@rustanything.ai](mailto:hello@rustanything.ai).

## Lisensya

Lisensyado sa ilalim ng [MIT](../LICENSE-MIT). © [Erkam Yaman](https://github.com/erkamyaman). Iyo ang mga port at generated code sa sarili mong repository.

Maliban kung tahasan mong sasabihin ang iba, ang mga contribution na isusumite mo para maisama sa rust-anything ay saklaw ng MIT license, nang walang karagdagang kondisyon.
