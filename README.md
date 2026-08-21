# OmniSpace AI

**Windows storage intelligence for infrastructure teams.**

OmniSpace AI scans local volumes and SMB shares, indexes every file into a
per-scan SQLite database, and answers size, age, ownership and duplication
questions over the result. It is a desktop application: a Rust core doing the
enumeration and indexing, a React interface over it, and an AI analyst that can
read the index but cannot touch a single file.

[![Release](https://img.shields.io/badge/release-1.0.0--rc.1-blue)](RELEASE_NOTES.md)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64-lightgrey)](docs/INSTALLATION.md)
[![License](https://img.shields.io/badge/license-MIT-green)](LICENSE)

![The scan workspace: directory tree, summary cards, treemap and largest files](docs/images/scan-workspace-overview.png)

> **This is a release candidate.** 1.0.0-rc.1 is feature-complete and has passed
> a full adversarial security audit, but packaging gaps remain open and no
> performance figure in this project has been measured on Windows. Read the
> [Release Notes](RELEASE_NOTES.md) before deploying it anywhere that matters.

---

## Why it exists

Disk-usage tools tend to answer one question — what is big — and stop. On a
file server the questions that actually drive a cleanup are harder: what is
big _and_ stale, who owns it, how much of it is duplicated, and what can be
removed without breaking someone's Monday.

OmniSpace AI is built around three commitments:

**It does not guess.** Where the filesystem declines to report allocated size,
the interface says `Unavailable` or gives a `≥` lower bound rather than
substituting logical size. Hard links are disclosed and counted, not silently
deduplicated. Directories that could not be read appear as errors, never as
empty folders. A number you can read off the screen is a number the filesystem
actually reported.

**Destructive work is rehearsed before it runs.** Every file operation is
previewed against the live filesystem, journalled before it starts, and
re-validated per item on file identity immediately before anything is touched.
Recoverability is stated up front. Recycling refuses rather than quietly
downgrading to a permanent delete on a volume with no Recycle Bin.

**The AI cannot change anything.** Not by policy or prompt instruction, but
because the analyst holds three read-only interfaces and eleven query tools.
There is no mutation tool for it to call, and one cannot be written without
changing the type signature first.

---

## What it does

### Scan local volumes and network shares

![The add-location wizard](docs/images/add-location-wizard.png)

Point it at a drive letter, a folder or a UNC path. Scans run concurrently
under a global worker budget, so a slow SMB scan cannot starve a local one.
Long paths, Unicode names and reparse points are handled natively. Scans can be
paused during enumeration and genuinely hand their workers back.

Four profiles — Quick, Standard, Admin and Custom — trade collection depth
against time. Owner SIDs are collected by the Admin profile.

### Explore the result

![The files grid with server-side sorting and filtering](docs/images/scan-workspace-files.png)

A virtualized grid over the whole index, with server-side sort, filter and
paging — a two-million-row scan browses at the same speed as a small one.
Filter by name, extension, size band, age band, type or error state. Every view
is addressable by URL, so a finding can be sent to a colleague as a link.

### See where the space went

![Squarified treemap coloured by folder](docs/images/treemap.png)

A squarified treemap of the current scope, colourable by folder or extension,
with smaller entries grouped into a single "Other" tile rather than rendered as
unreadable slivers. Click a folder to drill in.

### Break it down by extension, age and owner

![Breakdown by file age with stale-data thresholds](docs/images/breakdown-age.png)

Where the space is by file type, how much of it has not been touched in a
configurable number of days, and who owns it. Every breakdown clicks through to
a filtered file list, so an aggregate is always one step from the files behind
it.

### Find duplicates

![Confirmed duplicate groups ordered by recoverable bytes](docs/images/duplicates-results.png)

A staged pipeline — size candidates, optional head/tail fingerprint, full
SHA-256, optional byte-for-byte verification. Every read revalidates size and
modification time before and after; a file that drifts becomes a reported
failure, never a match.

Groups are ordered by recoverable bytes, counting distinct physical files, so
hard links are not presented as reclaimable space. Nothing is preselected and
no copy is nominated as the one to keep — duplicate detection reports, and the
decision stays with you.

### Act on what you find

![Operation preview showing counts, recoverability and warnings](docs/images/operation-preview.png)

Copy, move, rename, archive to ZIP, recycle, quarantine or permanently delete.
The preview resolves items from the index without opening or modifying
anything, and reports counts, bytes, collisions, missing items and how
recoverable the result will be. Permanent deletion requires typing the word.

Quarantine moves files to a dated folder, preferring the same share so an SMB
quarantine is a server-side rename rather than a copy across the wire.

### Ask questions in plain language

![The AI analyst answering a question grounded in scan data](docs/images/ai-analyst.png)

An optional analyst that queries the scan index through eleven read-only tools
and cites what it used, with each tool call producing a chip that deep-links
into the matching view. It is grounded: every figure must come from a tool
result, partial and imported scans must be declared as such, and truncated
results report their dropped count so a cut-off list is never presented as
complete.

**File contents never leave the machine — nothing is ever opened or read.**
Filenames, paths, sizes, dates and owner names are sent to the configured
provider when the analyst is enabled. The application discloses this before
first use, and the endpoint can be pointed at a self-hosted gateway.

### Share and archive results

Export a scan as a self-contained `.omniscan` package that another machine can
import as a read-only snapshot, or produce CSV and XLSX reports with a
disclosure preamble recording the scan root, the filters in effect and any
incomplete data.

---

### Stay current

**Settings → Updates** checks for a newer version and installs it in place.
The check is manual — nothing contacts the network on launch, on a timer, or in
the background. Updates are cryptographically signed, and an installation only
accepts a payload signed by the key compiled into it.

---

## Installation

Download the setup executable or portable ZIP, verify it against
`SHA256SUMS.txt`, and run it. Windows 10 1607 or later, x64, with the WebView2
runtime.

**Artifacts in this release are unsigned**, so installation begins with a
SmartScreen warning and a UAC prompt reading "Unknown publisher". The checksum
file is the only provenance available.

Full requirements, silent installation, Group Policy considerations, air-gapped
deployment, capacity planning and removal are in the
**[Installation Guide](docs/INSTALLATION.md)**.

---

## Documentation

|                                                   |                                                                |
| ------------------------------------------------- | -------------------------------------------------------------- |
| **[Installation Guide](docs/INSTALLATION.md)**    | Requirements, deployment, enterprise considerations, uninstall |
| **[User Guide](docs/USER_GUIDE.md)**              | Walkthrough of every feature                                   |
| **[Troubleshooting](docs/TROUBLESHOOTING.md)**    | Symptoms, causes and workarounds                               |
| **[Release Notes](RELEASE_NOTES.md)**             | What ships, what does not, and every known limitation          |
| **[Security & Privacy](SECURITY_AND_PRIVACY.md)** | Data handling and the AI boundary                              |
| **[Accessibility](docs/ACCESSIBILITY.md)**        | What was verified, and what was not                            |
| **[V1 Release Audit](V1_RELEASE_AUDIT.md)**       | The adversarial pre-release review, in full                    |

For contributors: **[Development Guide](docs/DEVELOPMENT.md)**,
[Contributing](CONTRIBUTING.md), [Architecture](ARCHITECTURE.md), and the
[decision records](docs/adr/).

---

## What this release does not do

Stated plainly here because a storage tool that overstates itself is worse than
one that does less. The complete list is in the
[Release Notes](RELEASE_NOTES.md).

- **In-application elevation does not work.** The privileged helper is not
  bundled, so folders the scanning account cannot read stay unread. Scan with an
  account that already has access.
- **No MSI**, so no Group Policy software installation or MSI-based SCCM and
  Intune deployment.
- **Signing depends on the build agent holding a certificate.** An unsigned
  build warns through SmartScreen on every install.
- **File operations have no undo** and no protected-path guard. The preview and
  the typed confirmation are the safeguards.
- **Windows performance is unmeasured.** Every published benchmark figure comes
  from a synthetic fixture on macOS. No number in this project describes NTFS,
  Win32 enumeration or SMB.
- **One Windows environment has been tested.** There is no differential coverage
  of Windows 10 versus 11 versus Server, of a domain-joined host, or of a real
  SMB share.

---

## License

MIT. See [LICENSE](LICENSE).
