# Changelog

All notable changes to ccx. Releases are cut automatically from the commit history (docs/releases.md).

## [0.77.0] - 2027-01-02

### Features

- self-audit: File tasks for freezes, restart loops, unread messages, repeated errors, slow starts and warnings that keep coming back (`59785bd`)
- self-audit: Record ccx's own freezes, wasted processes, unread agent messages, shown errors and start time (`267c1b1`)
- updates: Keep rtk up to date along with claude, cswap and ccx (`db495cc`)
- settings: Add a switch for starting Claude ahead of the first message (`66834de`)

### Fixes

- lock: Really move a blocked build to the separate output when the rtk hook is on, as Claude is told (`7a7868f`)
- rtk: Stop a search that rtk garbles from finding nothing or hanging, and point Claude to the Grep tool (`c180863`)
- drafts: Keep a folder's unsent message when you send in one of its saved sessions (`7886263`)
- git: Remove a separate copy whose session has ended, and never delete files behind a folder link (`56dd09e`)

### Other changes

- hooks: Run shell commands sooner, with one short check before each instead of up to ten (`55bea4b`)
- checks: Check a call against your written rules five times faster (`440f6c8`)
- sessions: Start Claude while you write, in separate copies and reopened sessions too (`e5d62b4`)

## [0.76.0] - 2027-01-02

### Features

- sessions: Close the session on screen with Ctrl+W (`3f8776a`)
- app: Offer to install Claude Code and cswap when they are missing (`f75fbdd`)

### Fixes

- guard: Let a big cat run with a note instead of refusing it and costing a turn (`16ee5c3`)
- app: Turn the automatic separate copy off again once the folder is free (`ad3566e`)
- messaging: Refuse once a message to a session on another project (`47c6188`)
- hooks: End a hook test run at its timeout, including what the hook started (`e4b9c7c`)

## [0.75.0] - 2027-01-01

### Features

- md: Smart punctuation, image links, hidden HTML comments and table column alignment (`81a1b72`)

### Fixes

- guard: Refuse a reworded oversized cat again instead of treating it as the retry (`f707539`)

### Other changes

- Start no codex process until ChatGPT is used in this run (`81cc437`)

## [0.74.0] - 2026-12-30

### Features

- improve: Say when a guard or saver task's fault has stopped (`9ba25e7`)
- improve: Weigh the cost of a saver's extra steps against what it saved (`1462504`)

### Fixes

- improve: Stop the loop audit advising a Revert that would refuse hand-edited lines (`d8178fe`)
- improve: Give no verdict on a change when the difference could be chance (`88d0bd0`)

## [0.73.0] - 2026-12-30

### Features

- improve: Say when a weekly-check task's fault has stopped being logged (`90f4b4c`)

### Fixes

- improve: Do not group a huge output under a command that only wrote a file or printed a label (`7e0a86a`)
- dictation: Clear the failure message after a while, on click or on switching sessions (`07f95c3`)
- messaging: Stop waiting on another session once it has gone quiet (`5dae83f`)
- quality: Say that commit checks count against the weekly spend cap (`e44174e`)

## [0.72.0] - 2026-12-30

### Features

- improve: Show how each model has done in this folder (`e1065bb`)
- retro: Choose a better model to review your sessions (`c054e4b`)
- improve: Show what the commit check has been worth (`f3b6d6f`)
- retro: Learn from work that a commit left out (`a3f64c1`)
- quality: Check a turn's commits against what you asked (`7189ca4`)

### Fixes

- accounts: Let pinned sessions write Claude's memory without stopping on a permission prompt (`4440455`)
- retro: A retro through Codex no longer starts the MCP servers of your Codex config (`f7c2044`)

## [0.71.1] - 2026-12-30

### Fixes

- improve: Group a shell message like 'no such file' by the program that printed it (`4230b02`)
- improve: A check made from huge reads lets a ranged read of the same file run (`114d3d0`)
- improve: Call an accepted change worse only when the failure it targets rose (`640b6b6`)

## [0.71.0] - 2026-12-29

### Features

- Show which self-improvement proposals are on trial (`542c0dc`)

### Fixes

- worktree: Retry a skipped merge after ccx restarts (`5e6bf9c`)
- chatgpt: Stop the window freezing while a new ChatGPT session looks up hook trust (`1e68b1c`)
- chatgpt: Keep saved ChatGPT sessions listed when Codex is slow to answer (`4901d80`)
- tasks: Show one current task in a steered list and fold older finished ones (`32866ca`)

## [0.70.0] - 2026-12-29

### Features

- Make spawned agents stand out in the transcript (`dccf135`)
- agents: Attribute Codex hook usage (`a96a4b6`)

### Fixes

- Keep image previews when a session is reopened (`0d446b4`)

## [0.69.0] - 2026-12-29

### Features

- retro: Learn from commands that work but are run one at a time in session after session (`82ab679`)
- improve: Offer a line two projects learnt to every project (`4dd447c`)

### Fixes

- chatgpt: Show a question while Codex is still working, and send the answer into that turn (`5693b53`)

## [0.68.0] - 2026-12-29

### Features

- improve: Start a session for an accepted note, and keep it open until done (`172279d`)
- improve: Check a broken rule yourself: ccx refuses a matching call once a session (`effb87f`)
- improve: Give a failure that keeps coming back one retro with all its examples (`4b21c33`)

## [0.67.0] - 2026-12-29

### Features

- improve: Check monthly figures of ccx's savers weekly, and file a task when one is undone too often to pay (`7e6d195`)
- improve: Merge learned CLAUDE.md lines that say the same thing into one, revertible (`b753b3d`)
- improve: Try a proposed CLAUDE.md line in every other new session, and count its failure with and without it (`485e193`)

### Fixes

- chat: Show a hovered reply's token count in the margin, faded in after a short rest, so no text moves (`864d16c`)

## [0.66.0] - 2026-12-28

### Features

- retro: Learn from how you answer questions, to propose a preference instead of asking again (`2b81c40`)
- improve: Learn from bugs that got through, traced from each fix to the change that caused it (`efbc307`)

### Fixes

- improve: An unused weekly retro budget no longer reads "$-0.00" (`0bc83c0`)
- chat: Move rows down for a hovered reply's token count instead of covering the next one (`0e20053`)

## [0.65.0] - 2026-12-28

### Features

- improve: Ccx checks its own log and guard records weekly and files what is unusual as a task (`c67a3da`)
- improve: File what ccx itself should handle as a task, from a retro or a rejected proposal (`bef673a`)
- transcript: File paths are links that open in your editor at the line (Ctrl+click: Explorer) (`4bdf0eb`)

### Fixes

- tasks: Don't list stopped or dead background tasks as running (`45d9add`)
- tests: Tell apart failed tests of one name when the output names no package (`0f67fe0`)

## [0.64.0] - 2026-12-26

### Features

- tests: Say which failed tests are flaky, and add `ccx check` for what uncommitted files affect (`096764f`)
- git: View each changed file's diff in the Git card (`c518db6`)

### Fixes

- git: The Confirm button says at once that the push or commit is running and takes no second click (`fb00697`)

## [0.63.1] - 2026-12-26

### Fixes

- prompt: Tell Claude that rtk grep has no --glob (`5565fcb`)
- worktree: A merge blocked by uncommitted work names the files and is tried again when the way is clear (`0c7645a`)
- retro: Propose removing a rule as ineffective only when its own failure recurs (`091c47a`)
- session: A turn that completed is no longer treated as failed when Claude Code flags it as an error (`c6fc44c`)

## [0.63.0] - 2026-12-25

### Features

- ui: Draw emoji with Twemoji instead of the Windows emoji (`f4c3bdc`)

### Fixes

- retro: Commit the CLAUDE.md or skill change an accepted or reverted proposal makes (`5b58f66`)
- improve: Rejecting, editing or reverting a proposal keeps what another ccx window saved (`c8c6881`)
- retro: Refuse proposed allow rules that let any command through rtk, python, npx or a chained command (`b0236d3`)
- retro: Show the whole CLAUDE.md, drop proposals that cite no evidence and ask for notes on tool quirks (`007b453`)
- retro: Count failed retro and skill evaluation runs toward the weekly spend cap (`10986b8`)
- retro: Retros, skill evaluations and commit message drafts no longer pay for the schemas of MCP tools they cannot use (`cda3dfa`)
- retro: Judge sessions on real friction, not compaction text, empty searches or commands that only share a cd (`ab13ad8`)
- ui: Keep the task list in progress while a background task runs instead of calling it paused (`b8968f5`)

### Other changes

- guard: Run one build-lock hook per shell call instead of twelve, and release without being waited for (`4a7fc25`)

## [0.62.0] - 2026-12-24

### Features

- prompt: Tell Claude that ls fails on any missing path and that a rewritten command can be refused in auto mode (`8b9520c`)

### Fixes

- guard: The bulk-output guard no longer refuses heredocs written to files, sed ranges or scripts that only summarise (`f76af2e`)
- context: The context meter uses the window from /context, and its breakdown follows the running turn (`4c2965d`)

## [0.61.0] - 2026-12-23

### Features

- ui: Tidier workflow cards, page titles, prompts page and sidebar folder card (`2bfc6a1`)
- composer: Chips shrink to icons in a narrow window instead of cutting their labels to dots (`25ff146`)
- chat: Questions, plans and waiting sessions read in plain words (`aa9c35d`)
- search: Results say who wrote them and snippets end on a whole line (`b717203`)
- usage: One colour scale for every usage figure, and one context bar in the panel (`5157540`)
- settings: Lists, steppers, switches, text fields and shortcuts look the same on every page (`f3768e0`)
- theme: Hover fills show on every card and menu, and light theme cards are lighter than the page (`508fad2`)
- models: Offer Opus 5.6 and Sonnet 5.6 in the model picker (`173a543`)

### Fixes

- limit: The limit card says "automatically tomorrow 00:14", not "at tomorrow" (`647d740`)
- start: The start screen and welcome card are no longer cut off in a low window (`066546f`)
- ui: Escape closes the open dialog instead of stopping the turn, and dialogs no longer stack (`42eb8f0`)
- settings: A page opens at its top instead of where the last one was scrolled to (`66a6822`)
- theme: User_bg colours your message card again (`df72418`)

## [0.60.0] - 2026-12-22

### Features

- git: Carry on a conversation in the main checkout after Merge and remove (`dec79bf`)
- sidebar: List a separate copy under its repo in the folder picker (`9acc828`)
- sidebar: Name a separate copy after its repo, not only its generated name (`0f8387b`)
- git: Add Merge and remove to the git card of a worktree session (`f295a4b`)
- git: Merge a session worktree and remove it in one safe step (`3ed4fa7`)

## [0.59.0] - 2026-12-22

### Features

- stats: Time render, pump and parked sessions in --stats (`22bb410`)

### Fixes

- workflow: Suggest a retro on rate, not count, for long sessions (`46bc816`)

### Other changes

- panel: Walk process trees off the UI thread, and not while folded (`42e1ba3`)

## [0.58.0] - 2026-12-21

### Features

- chat: Messages between sessions read in plain words for Claude and ChatGPT, and ChatGPT lists the open sessions without asking (`b80a13b`)
- git: Commit messages are drafted by the session's own agent, ChatGPT included (`fa899f9`)
- models: Local models Claude Code cannot run on are greyed out with the reason (`40562ab`)
- chatgpt: Codex's own login reads Login 1, and ChatGPT login cards use the Claude cards' buttons (`08e466a`)
- chatgpt: Older ChatGPT sessions load from a row at the end of the sidebar list (`5845284`)
- chatgpt: Sign in to more than one ChatGPT login and pick one per session (`332fbcf`)
- peers: The conflict guard names send_message when a ChatGPT session is involved, and send_message can subscribe without a message (`451236e`)
- chatgpt: Rewind, edit, branch and search ChatGPT conversations like Claude's (`f788ec7`)
- peers: Show who a ChatGPT session waits for, and tell it when that session goes idle or closes (`e0ae6ed`)
- chatgpt: List Codex commands and skills with descriptions in the / menu (`f2f1ab0`)
- chatgpt: Switch model and effort mid-session, approve plans, answer questions and steer running turns (`fa3fad9`)
- chatgpt: Drive Codex's plan mode, questions, /compact, /review, skills and live model changes (`2e065b1`)
- markdown: Draw stats cards, status chips, callouts and source pills in the transcript (`a036453`)
- markdown: Draw mermaid diagrams bare in the ccx theme, off the UI thread, and open them full size on click (`348890e`)
- markdown: Preview embedded markdown and html fences with a Source/Preview toggle (`a8fab22`)
- markdown: Draw mermaid fences as diagrams, falling back to code when they don't parse (`a982d7d`)
- agents: Name the session's agent in plan and deny boxes, window title, tips and usage note (`d1bdc21`)

### Fixes

- history: Messages in a reopened session show when they were written, not when the session was opened (`8067aa9`)
- chatgpt: Workflow runs and retros on ChatGPT no longer show a cost of $0.00 (`54ddfd1`)
- chatgpt: A ChatGPT session's row no longer shows a Claude account number, only its own login when there are several (`5e5ae9b`)
- chatgpt: A handoff or follow-up of a ChatGPT session stays with ChatGPT, on its model and login (`5bbb650`)
- chatgpt: A separate copy gives a ChatGPT session its own git worktree, instead of working in the main checkout (`9c020d1`)
- chatgpt: Deleting an open ChatGPT session no longer fails while Codex is still closing it (`8f15666`)
- commit-mine: Ccx commit-mine works from a ChatGPT session's shell (`657d6e7`)
- chatgpt: ChatGPT sessions commit when asked to, instead of stopping at the read-only .git folder (`329eb8b`)
- chatgpt: The side panel of a ChatGPT session shows its model by name and drops the price, Remote Control and read dedup (`20859bb`)
- chatgpt: Notices, tips and settings text name the agent in use instead of always Claude (`95eda6c`)
- models: The model list opens on the session's agent and no longer names a ChatGPT model as Claude's default (`1e1aa71`)
- context: A ChatGPT turn no longer changes the context gauge of Claude sessions (`c48d2d0`)
- chatgpt: A rebuild keeps running ChatGPT sessions as ChatGPT sessions (`84989ef`)
- rewind: Going back to the first message sent after reopening a session keeps the saved conversation (`e09a9a5`)

### Other changes

- session: Move the Codex half of the session driver into its own module (`04abcf7`)

## [0.57.0] - 2026-12-21

### Features

- search: List matching ChatGPT threads in the global search overlay (`45f4565`)
- codex: Offer Codex its own permission modes (ask, workspace write, read-only) in the picker (`5d699c4`)
- discord: Describe ccx as a client for coding agents in Rich Presence (`f9f9d4f`)

## [0.56.0] - 2026-12-21

### Features

- chat: Show how long a thought took in its Thought row, for agents that send no thinking text (`4e50c93`)
- codex: Send ccx's guidance to Codex as developer instructions and tell agents that "continue X" means do the work (`07bc8c7`)
- accounts: Show the ChatGPT sign-in link and one-time code, add a device-code sign-in and Sign out (`55a219e`)
- chat: Show a working line under the last message while a turn runs and nothing else shows progress (`6210349`)
- codex: Offer each ChatGPT model's own reasoning levels in the effort chip and send the pick with every turn (`a7ec00a`)
- codex: Name a ChatGPT session from the first sentence of its prompt and save it as the thread name (`1e3b2e2`)
- chat: Show an image's file path in its thumbnail tooltip and in the full-size view (`4c3c608`)
- chat: Count shell-written files as edits in the run summary and the Edited-files card (`d98bfe2`)
- accounts: Split the Accounts page into Claude and ChatGPT sections (`ac4bca5`)

### Fixes

- chat: Remove redundant working footer (`5085465`)
- chat: Show message token counts on hover again by restoring the visibility-based reveal (`a735ab4`)
- chat: Name the agent in the permission prompt title instead of always saying Claude (`00c075f`)
- chat: Leave files another session edited off this session's Edited-files card (`0910218`)
- settings: Stop the Plan limits row naming 5-hour and weekly windows for accounts with other windows (`0220ee9`)
- chat: Stop the plan usage chip tooltip naming 5-hour and weekly limits for accounts with other windows (`993ff7f`)
- chat: Stop showing another session's file changes as this turn's Edited files card (`2915650`)
- codex: Look up hook trust off the window thread so unticking Separate copy on a ChatGPT session no longer freezes it for 3 seconds (`0163158`)
- chat: Show message token counts by pushing messages aside instead of overlapping or leaving a gap (`160ed61`)
- codex: Show reasoning, replies and tool calls as they happen and use Codex's thread name as the title (`43a963b`)
- agents: Warm a process after switching agent so the first ChatGPT message does not freeze the window (`7c1d222`)
- markdown: Render links to file paths containing spaces as links (`b2e67cb`)
- drafts: Refresh the stored draft when a message is sent so the sidebar stops showing a stale draft (`49b3a9c`)
- agents: List ChatGPT models, start on the login's default and stop reporting a deliberate exit as a crash (`6da9e8a`)

### Other changes

- chat: Read a folder's git HEAD off the UI thread when switching or closing sessions (`c521b62`)
- codex: Keep one app-server for history reads so opening an old ChatGPT thread skips the process start (`a39009e`)

## [0.55.0] - 2026-12-19

### Features

- agents: Re-read ChatGPT rate limits when each turn ends (`ac24d7f`)
- agents: Run the commit guard on ChatGPT shell commands (`d7f6e44`)
- agents: Add a More ChatGPT link to the sidebar's saved-thread list (`eb91df4`)

### Fixes

- agents: Show a permission card for ChatGPT's MCP tool approvals (`16290bd`)

## [0.54.0] - 2026-12-19

### Features

- agents: Steer a running ChatGPT turn with turn/steer (`1b073f0`)
- agents: Add saved ChatGPT threads to the sidebar search by title (`5f34124`)
- agents: Page and search saved ChatGPT threads through thread/list (`67d0708`)

## [0.53.0] - 2026-12-19

### Features

- agents: Run the conflict guard's edit hooks on ChatGPT apply_patch edits (`d22c121`)
- agents: Read ChatGPT's plan usage as soon as a thread is ready (`e9cd3df`)

### Fixes

- agents: Fill a ChatGPT file-change approval card with the paths from its started item (`b746be7`)
- chat: Count a session with only notices as not started when switching agent (`46429b9`)
- chat: Leave a ChatGPT session from the model menu by opening a new one (`29e24fd`)
- chat: Keep the hover token count clear of a notice right under the reply (`8fffe42`)

## [0.52.0] - 2026-12-19

### Features

- agents: Run ccx's output filter as a hook on Codex sessions (`194d06d`)
- agents: Give the output filter a PowerShell form for Codex's shell (`7d52adc`)
- agents: Name the session's agent on the start screen, git panel and notices (`081a4a7`)
- agents: Show a ChatGPT session's own plan windows in the usage meter (`2891c3e`)

### Fixes

- agents: Name ChatGPT plan windows by their length instead of calling them 5h and 7d (`abd7fc6`)
- agents: Keep ChatGPT rate limits out of the active Claude account's meter (`d75459b`)

## [0.51.0] - 2026-12-18

### Features

- messaging: Sessions of any agent can message each other through the broker (`79c893e`)
- messaging: Ccx mcp peers server with send_message and list_sessions (`0d9e16b`)
- agents: Pass MCP servers to Codex as config overrides, not config.toml edits (`cf8a9b2`)
- messaging: Idle notices ride the broker's own delivery path (`a5a14c7`)
- messaging: Broker core for messages between any two sessions (`37bd870`)
- agents: Choose the agent that runs retros and workflows (`1cd398f`)
- retro: Pick the retro runner and let a workflow name its agent (`b2c5f71`)
- retro: Run the retro through codex exec with a strict output schema (`51ca835`)
- retro: Review saved ChatGPT threads with the same friction signals (`26c5543`)
- retro: Name the reviewed session's product in the retro prompt (`0dc00de`)
- agents: List saved ChatGPT threads in the sidebar and reopen them (`a5dc76a`)
- agents: List and read saved Codex threads through a short-lived app-server (`9373731`)
- agents: Read Codex thread lists and saved threads from app-server results (`03b017d`)
- agents: Name the session's agent on permission, question and plan cards and in notifications (`e585244`)
- agents: Choose ChatGPT in the model list, label replies by agent and mark recent rows (`c22adff`)
- agents: Pick the coding agent in Settings, keep it per session and mark live rows (`8faa05c`)
- git: Ask before merging a separate copy, on by default (`c10fe43`)
- model-picker: Collapse and expand the model groups by clicking their headings (`60942da`)
- local-models: Hide context meter, plan limits, tips and cost rows for local models (`dae4243`)
- agents: Send images and live mode changes to Codex, test file-change cards (`6739a6f`)
- agents: Run a Codex session through codex app-server (`2dfcb01`)
- agents: Make CLAUDE.md for Claude from AGENTS.md when a folder has none (`6979a20`)
- agents: Make AGENTS.md for Codex from CLAUDE.md when a folder has none (`4a022c4`)
- agents: Translate Codex app-server lines into the shared event stream (`0104ca9`)
- agents: Grouped model list with installed Ollama models, local spawn and first-run agent card (`a97b427`)
- chat: Show a message's token count under it on hover (`be71b46`)

### Fixes

- agents: Name the session's agent in the allow-rule, mode and follow-up notices (`f7692fe`)
- retro: File a ChatGPT thread's proposals under the thread's own folder (`2f9fa59`)
- agents: Show ChatGPT on the model chip when the session runs on it, not a leftover Local pick (`13c34c1`)
- chat: Overlay the hover token count so replies keep no blank padding (`f5d623d`)
- model-picker: Probe Ollama off the UI thread, auto-start it and refresh the local list live (`ab5f45e`)
- model-picker: Show the cache re-read warning once under the Claude heading (`c7ff54b`)
- accounts: Paste the authentication code a sign-in page asks for (`6414642`)

### Other changes

- efficiency: Merge overlapping rules in the efficiency prompt (`808d29e`)

## [0.50.0] - 2026-12-18

### Features

- settings: Word settings text for the active agent instead of Claude (`5424d14`)
- settings: Add the agent setting, gated like env (`95ebc0b`)
- session: Add the Agent type and refuse agents without a driver (`aca0d3c`)
- guard: Refuse once a Bash call that prints a big cat bundle or a whole transcript into the context (`c47bdfd`)
- tools: Syntax highlighting and kept indents for code in tool cards (`937cfee`)
- accounts: Show when an account's login has expired and offer to sign in again (`be80580`)

### Fixes

- sidebar: Show a worktree session under its main folder, not as a folder of its own (`3474c0c`)
- history: Keep thinking text when a saved session is reopened (`0d9c3c4`)
- history: List a folder's worktree sessions in its session list (`2af857d`)
- accounts: Sign in first when switching to an account whose login expired (`c2a42c9`)
- worktree: Tell Claude that ccx merges session worktrees when auto-merge is on (`04736cc`)
- history: Keep probe and Claude desktop app folders out of the folder lists (`fad92d3`)

## [0.49.0] - 2026-12-16

### Features

- images: Copy images to the clipboard from thumbnails and the full-size view (`19dd137`)
- links: Pointer, dotted underline and page preview on hovering a link (`6c94241`)

### Fixes

- handoff: Don't quote the old handoff note when handing off again (`414900b`)
- tools: Make Run in background react at once (`16cb164`)
- tasks: Keep a pinned task list above the composer across a rebuild (`313bd6f`)

## [0.48.0] - 2026-12-14

### Features

- handoff: Name the account a follow-up session runs on (`36a90e1`)
- usage: Count retro and skill eval tokens in token history (`686bebb`)
- handoff: Let Claude start a follow-up session when you ask it to (`8297d5d`)

### Fixes

- retro: Do not call a rule a one-off when its failure cannot be measured (`07cbd79`)
- lock: Name the build holding the lock and say the refused call ran nothing (`69bdd24`)
- handoff: Keep a follow-up session where the work it continues is (`1894624`)

## [0.47.0] - 2026-12-14

### Features

- sessions: Start on a separate copy while another session works in the folder (`c147282`)
- ui: Turn on a separate copy in one click from the start screen (`fb11bd2`)

### Fixes

- git: Start separate copies from your current commit instead of the last pushed one (`436922c`)

## [0.46.0] - 2026-12-14

### Features

- ui: Show permission card shortcuts as keycaps (`606dd4c`)
- improve: Judge accepted changes by the failure they target and offer to remove rules that do nothing (`a7907ab`)

### Fixes

- ui: Fit large images to the window and allow zooming and panning them (`32e36ca`)

### Other changes

- prompt: Tell sessions not to dump several whole files in one call (`737f96b`)
- prompt: Tell sessions that rtk grep needs -r for a folder (`bafa066`)

## [0.45.0] - 2026-12-13

### Features

- sessions: Chat without a project folder with No folder sessions (`3bef3c3`)
- improve: Choose which stored account retros and skill evals run on (`1b36af5`)
- accounts: Hand a session off to the account with most room when it hits a usage limit and continue there at once (`16dab07`)

### Fixes

- ui: Wrap long proposal text inside its row in the Improvements lists (`fa53216`)

### Other changes

- ui: Show a session's last known branch at once when switching to it (`da0f110`)

## [0.44.0] - 2026-12-11

### Features

- chat: Show what a /command or @file mention is when hovering it in a sent message (`d3ac722`)
- commit-mine: Add a partial_commits setting, on by default, to turn partial commits off (`85baac3`)

### Fixes

- commit-mine: Word the shell-edit note so Claude does not read its own edit as unrecorded (`36f05cd`)
- guard: Stop naming a session whose edits of a file were committed or undone once the file was seen clean (`ed7cfb7`)
- commit-mine: Take shell edits made earlier in the same Bash call as the commit (`0ef4c7e`)

### Other changes

- guard: Say a guard line once per tool call, not once per matching if rule (`c29e87e`)

## [0.43.0] - 2026-12-11

### Features

- commit-mine: Split a shared file holding shell edits by taking the other session's recorded edits out (`84e8ae2`)
- commit-mine: Commit the files that can be split and list the ones left out, instead of committing nothing (`3a20fd9`)

### Fixes

- term: Send a space for the spacebar even when the platform gives no key text (`a89746b`)
- ui: Show the text selection highlight over inline code (`2a0dbf3`)

## [0.42.0] - 2026-12-11

### Features

- ui: Import themes from a file or the clipboard into the theme bank, copy them out, and mark the one in use (`28a9263`)
- ui: Stop a running background task from its card or output view (`23ad9be`)

### Fixes

- guard: Remember a refusal per file set so a reworded retry goes through, and warn instead of refusing files the command names or a build rewrote (`9bf93ea`)
- env: Restart the session after folder variables change so it uses them (`e23d9ea`)
- ui: Lay out the start-screen folder buttons in explicit rows so Options never overlaps them (`98fef06`)
- ui: Stop the Options header overlapping the folder buttons on the start screen (`55548f2`)
- ui: Keep the separate copy chip visible on resumed and reloaded worktree sessions (`6759c70`)

## [0.41.0] - 2026-12-11

### Features

- git: Optionally merge a session worktree into the main checkout when a turn ends (`4816d30`)
- ui: New sessions remember the separate-copy (worktree) choice, with a setting to turn it off (`e75bc58`)
- ui: Show back-to-back edits of one file as a single card (`78d231c`)

### Fixes

- ui: Show a switch instead of a dropdown chevron on the separate copy and Fast chips (`ae70236`)
- accounts: Wait for background tasks before switching or restarting, and make Switch now immediate (`e4ef042`)

## [0.40.0] - 2026-12-11

### Features

- ui: Review plans in a sidebar beside the chat, with markdown sized to fit it (`dc2b8e9`)
- ui: The plan card reads in plain words, with Approve, Change and Cancel (`7f50ba6`)
- ui: The start screen asks which folder to work in, with recent folders, Options and example tasks (`08f561f`)

## [0.39.0] - 2026-12-11

### Features

- ui: Permission prompts and tool rows read as plain sentences, with the raw tool in a tooltip (`912d4f6`)
- discord: Customize the Rich Presence text with variables such as {title} and {sessions} (`03c8d11`)
- improve: Cap accepted and rejected rows to two lines with a Show more link when cut off (`4ce778a`)

## [0.38.0] - 2026-12-11

### Features

- ui: Toggle knobs slide on a flip and live status dots pulse two rings (`0556e6b`)
- tasks: A task list left open by a normal reply leaves the pinned spot once the session is idle (`f6e7059`)
- usage: Show per-tag turns, output and cost per turn in a Sessions by tag panel (`c36c8d2`)
- composer: Show a thumbnail of a pasted image in its attachment chip (`ec60f6a`)

### Fixes

- worktree: Keep the Worktree button when a new chat is pinned to an account (`81ff139`)
- tasks: Tell Claude its last tool call before the final reply must leave no open task (`cd3a32c`)

## [0.37.0] - 2026-12-11

### Features

- terse: No chatter between tool calls, no tool-output recaps, plain sentences for short answers (`bb42001`)
- usage: Tag sessions that ran terse replies, Remote Control or got a retro suggestion, and list them with ccx tags (`607c602`)
- sidebar: Outline the environment selector button in the theme accent (`b8666f7`)
- retro: Stop proposing rules the owner keeps rejecting (guard clashes, one-off efforts, rewordings) (`0cb1f0e`)

### Fixes

- retro: Show the retro the end of a long CLAUDE.md, cap earlier decisions in its prompt, and drop rules CLAUDE.md already has (`a6c6d5b`)

### Other changes

- improve: Stop the Self-improvement view reading files on every frame (`ad61821`)

## [0.36.0] - 2026-12-11

### Features

- efficiency: Tell Claude to finish every part of a plan that fits one session (`1e2a56f`)
- git: Keep files another session edited marked as Claude's (`9e95cd0`)
- bench: Record which targets failed and which calls were refused (`4309ef2`)
- bench: Run the benchmark on a stored account without switching to it (`a41e8e4`)

### Fixes

- remote: Show a prompt typed in Remote Control as a row (`2160c0c`)
- bench: Let a run filter its test output instead of refusing the command (`684b623`)

## [0.35.0] - 2026-12-10

### Features

- background: Show how long each background task has been running (`ca7240e`)
- bench: Add an outcome benchmark that redoes past commits and compares two setups (`250acd9`)
- sidebar: Make Stop waiting look like a button and animate it on hover (`3befda1`)

### Fixes

- sessions: Never idle-exit a session waiting on another one (`70e704a`)
- ui: Keep button hover looks when animations are off (`27378e5`)

## [0.34.2] - 2026-12-10

### Fixes

- settings: Read files saved with a byte-order mark and keep ones that do not parse (`f077374`)
- accounts: Keep reading cswap output past a line that is not UTF-8 (`39d01ca`)
- usage: Lose only the damaged line of a torn ledger, not the whole history (`2900a65`)
- history: Keep showing a session past a line broken by a crash (`a2c6e59`)
- workflows: Keep your own CLAUDE.md lines and rules when reverting, and stop schedules crashing (`6e52c08`)
- search: Accept quoted filter values and survive any typed query (`cfc9ff9`)
- checkpoint: Never restore over newer work, a damaged snapshot or the wrong version of a file (`804ca9e`)

## [0.34.1] - 2026-12-10

### Fixes

- guard: Notice another session's new files inside new folders (`8aa9d3a`)
- git: Commit exactly the ticked files, from a subfolder too, including renames and staged deletions (`b819399`)
- paste: Keep pasted lines intact and mask secrets the cleaner missed (`ab27615`)
- guard: See rtk, grouped and redirected git commits so the shared-checkout guard cannot be stepped around (`a536e5c`)
- permissions: Write and match rules as Claude Code reads them, and never offer an open-ended one (`f4ef09c`)
- filter: Stop the output filter allowing commands your permission settings would have stopped (`e8efa4b`)
- chat: Show an error that follows an interrupted turn, and end abandoned streaming rows (`bae87b0`)
- protocol: Stop long lines with non-ASCII text crashing the session reader (`5325039`)

## [0.34.0] - 2026-12-10

### Features

- permissions: Keyboard shortcuts for allow and deny, with hints on the buttons (`3f70e6e`)
- composer: Show "Queue a message" as the placeholder while a turn is running (`50ed672`)

### Fixes

- terminal: Finish runs once the scrollback is full, and read output back as printed (`8f3c2fa`)

## [0.33.0] - 2026-12-10

### Features

- home: Vary the greeting, composer placeholder and task suggestions per session (`ef8fc0c`)
- sidebar: Group saved sessions by date and show how old each is (`93231d3`)

### Fixes

- sidebar: Group dragged sessions by date too, keeping drag order within a group (`bcada75`)
- composer: Keep the status chips on one line in a narrow window (`614a9c5`)

## [0.32.0] - 2026-12-10

### Features

- usage: Show one total of what ccx saved in token history (`b47f974`)

### Fixes

- diff: Stop dissimilar edits freezing the window, and leave an unterminated last line unchanged (`963ff66`)
- ui: Close dropdowns and popovers when you click away from them (`0e56499`)
- markdown: Keep code and list blocks whole while streaming, and survive deeply nested input (`1ef993e`)
- settings: Stop the sidebar colour poking past the settings card's rounded left corners (`46f9ee1`)

## [0.31.0] - 2026-12-10

### Features

- usage: Estimate the output saved by terse replies (`3e4030c`)

### Fixes

- transcript: Keep the scroll position when a tool call is expanded or rows are re-measured (`c5dde6b`)
- workflows: Run a worktree workflow's check in the worktree, not in the main folder (`494da28`)

### Other changes

- sidebar: Switch the recent sessions list with the folder, without re-reading all history (`7fe84da`)

## [0.30.0] - 2026-12-09

### Features

- mcp: Remember the MCP servers a session disconnected and turn them off again when it restarts (`5c4da27`)
- sidebar: Mark sessions with a retro suggested until they are opened (`d573bc2`)
- tips: Warn what an effort change, MCP server change or Apply and restart costs the prompt cache (`4333db8`)

### Fixes

- dictation: Report audio problems and engine stops instead of sitting silently on Listening (`833aacf`)

## [0.29.0] - 2026-12-09

### Features

- settings: Add a 12-hour clock option for message and schedule times (`1bf791c`)
- settings: Add Code-page switches for output filter, filter over rtk and read dedup (`ba98ca3`)
- terminal: Let Claude read and run commands in the side terminal through two opt-in tools (`658a421`)
- retro: Show the retro friction that recurs across the folder's recent sessions, not just this one's (`8f41e46`)
- terminal: Follow the theme, select and copy with the mouse, report the mouse to programs (`cef4e7a`)
- guard: Say how to commit only your own paths when another session's files block a commit (`cc95d7f`)
- terminal: Add a side terminal per session and a Run button that sends Claude the output (`cbb820c`)
- chat: Show you and Claude as speakers with a left-aligned message card and a Claude reply header (`0335c1f`)
- settings: Ask for terse replies by default, 18% fewer output tokens with no measured quality loss (`3def18f`)
- build-lock: Rewrite blocked builds anywhere in a chain, behind rtk, env prefixes and quoted paths, and for more cargo and dotnet subcommands (`c7c5a04`)
- term: Add a shell in a pseudoconsole with a terminal grid and run tracking (`1b2b565`)
- build-lock: Rewrite a blocked cargo or dotnet build into the built side dir from the hook, with no refused turn (`b5bd665`)
- wiki: Add a code-map wiki generated from the crates and checked for drift in tests and CI (`16609b1`)
- panel: Count ccx's own processes in the Processes card (`37e938e`)
- composer: Mask secrets and strip terminal escape codes in pasted text, with a notice and Ctrl+Shift+V to paste the original (`cdb9251`)
- improve: Show the loop's self-audit in the Self-improvement view and refresh it after each decision (`1f52153`)
- improve: Audit the self-improvement loop itself for harmful, drifted, wasteful or stale changes (`bf2b27e`)
- ui: Put attach, dictate and send beside the message input and move the chips and usage meter into their own box (`702c672`)
- chat: Show a submitted AskUserQuestion answer as the user's own message in the chat (`12142cb`)
- ui: Pick the weekly spend cap and a folder's preferred account from a dropdown instead of a button that cycles (`3b575e1`)
- settings: Edit the custom system prompt in a multi-line box in Settings > Code (`86cb070`)
- ui: Add a soft accent glow to primary buttons, the send button and the focused composer, and a lift on secondary button hover (`351171c`)

### Fixes

- release: Bump the wiki crate's Cargo.lock version too so the locked release build passes (`ebbaede`)
- terminal: Type the keys Claude sends literally and take Enter and Ctrl+C as flags (`74a8d3f`)
- terminal: A run interrupted with Ctrl+C or ended by an error now finishes instead of staying "running" for good (`87b1635`)
- notify: Don't announce a finished turn while background tasks still run (`bc9d136`)
- build: Sync Cargo.lock with the 0.28.0 workspace version so --locked builds pass (`38cc14a`)
- retro: Skip a reworded copy of a proposal the inbox already holds (`1cb1ca6`)
- terminal: Report a PowerShell block's exit code from its last statement (`8b56da8`)
- improve: Suggest a retro for clashes with other sessions only from four, not three (`3afa5cd`)
- chat: Make Run in background work on a build that is still waiting for the build lock (`7f53679`)
- ui: Center the attach button, dictate button and input text vertically in the message box (`e6c326d`)
- ui: Keep Ctrl+K working after switching sessions with the quick switcher (`f020961`)
- usage: Credit each rise in a plan window to the session that reported it so session shares never add up past the account's (`5a53e7b`)

### Other changes

- build-lock: Hand a build back sooner by counting the holder's age, and offer only a side dir that is already built (`623a6dd`)

## [0.28.0] - 2026-12-09

### Features

- settings: Add a system_prompt setting that appends your own text to Claude's system prompt (`79f48cd`)
- ui: Shrink the side panels in narrow windows so the chat column keeps its width, and split the composer toolbar into a chips row and an actions row (`bb976c1`)
- permissions: Add an Allow similar calls button with a wider rule on classifier-denied tool rows (`a4560fd`)
- permissions: Hide the allow-rule offer once a rule already covers the denied call (`001ebc7`)
- permissions: Offer an allow rule on tool rows that auto mode's classifier denied (`9d60432`)

### Other changes

- improve: Keep the Improvements card's counts instead of reading .git for every proposal on every frame (`7742371`)

## [0.27.0] - 2026-12-09

### Features

- filter: Filter the command in front of a head or tail pipe when the user allows head and tail (`4fac685`)
- sidebar: Drag live and recent session rows to reorder them (`870be3e`)

### Fixes

- session: Wait 30 s after a background task ends before restarting the process, so its completion notification is not lost (`9334e73`)

## [0.26.0] - 2026-12-09

### Features

- retro: Propose edits to project skills and try the old and new text against each other before accepting (`5f6fe03`)
- settings: Terse replies also tighten analysis answers and lose the experimental label (`dc67062`)
- retro: Cap what retros and skill evals may cost in a week (`98a8eab`)
- workflow: Start git_commit workflows when HEAD moves, and add rebuild-and-fix with check_first and a built-in ccx build check (`8da2086`)
- tray: Status icon dots, Pause all queues, Resume all queues and a start-hidden setting (`5918c4d`)
- sidebar: Add a Drafts filter listing only sessions with an unsent draft (`241e155`)
- queue: Reorder queued messages by dragging or with Alt+Up and Alt+Down (`febdc16`)
- app: Add a Ctrl+K quick switcher for live and recent sessions (`b0f615a`)
- filter: Print long git status in the short form (`7c352d3`)
- filter: Drop the repeated --- and +++ path lines from git diff (`cff9090`)
- filter: Shorten git log dates and drop Co-Authored-By trailers (`9a878c6`)
- filter: Collapse a green cargo test run to one summary line (`24a2ae3`)
- filter: Fold short git status by folder and drop line-ending notices from git add, status and diff (`5c059a5`)

### Fixes

- accounts: Pinning one session no longer opens the switch-active-account box (`782738a`)

## [0.25.0] - 2026-12-09

### Features

- filter: Trim git diff context to one line either side of a change (`a914204`)
- usage: Show how much of the 5-hour and weekly windows a session has used (`d6693e3`)
- rtk: Tell Claude to write rtk commands itself when the rtk hook is installed (`9c6cf5b`)

### Fixes

- ui: Centre the rebuild toast's spinner vertically (`f4d8709`)

### Other changes

- sessions: Stop an edit's result waiting for the guard's ledger record (`1d0c752`)

## [0.24.0] - 2026-12-08

### Features

- filter: Filter each part of a chained command (&&, ||, ;) when every part would be allowed anyway, so cd-prefixed builds, tests and git calls get trimmed output too (`29f0460`)

### Fixes

- retro: Let retros propose fixes to the user's own hooks and permission rules again, ruling out only auto mode's no-verdict failures (`ddf5e9a`)
- retro: Stop proposing fixes to hooks, filters or auto mode in a user's project; tooling failures no longer count as session friction (`40cc62c`)
- remote: Add the ccx new hook once a turn ends when Remote Control was turned on mid-turn, so phone prompts starting with ccx new no longer reach the model until the next restart (`0e19c77`)
- filter: Stop treating a cd part of a chain as allowed without a rule, since the real CLI asks for it, so the filter never skips a prompt (`4cbfdb9`)

## [0.23.0] - 2026-12-08

### Features

- accounts: Pin one session to an account from the account chip, routing banner or usage-limit card (`540cfa6`)
- accounts: Track the account each session's process runs on, and keep plan usage per account (`a3ed066`)
- sessions: Run a session pinned to a stored account through `cswap run` (`12db822`)

### Fixes

- sessions: Release a build's lock as soon as its result arrives, so a build refused at the permission prompt or by another hook no longer holds other sessions back for the rest of the turn (`48b2571`)
- sessions: Let go of a session's build locks when its turn ends, so an interrupted build no longer blocks other sessions until its lock expires (`4ca0367`)

## [0.22.0] - 2026-12-08

### Features

- sessions: Make builds run from the PowerShell tool take turns in the build lock, and name other sessions' files when they fail (`cb0ba7a`)
- sessions: Add `ccx commit-mine`, which commits only this session's changes in files other sessions are editing too (`0ce7b22`)

### Other changes

- sessions: Work out once per file how git stores it in `ccx commit-mine`, and merge runs of one session's back-to-back edits as one change (`e17038a`)

## [0.21.0] - 2026-12-08

### Features

- sessions: Tell a session blocked by another's edits to wait for its idle notice instead of fixing them (`ef58239`)
- sessions: Keep a session running while it waits for another to go idle, and show what it waits for (`a77e235`)

### Fixes

- sessions: See the idle notice a waiting session is woken by, which Claude Code saves but does not send (`a3bcf29`)
- sessions: Show a session as working, with an undo checkpoint, during turns Claude Code starts by itself, such as after a background task finishes (`a83f28e`)

## [0.20.0] - 2026-12-08

### Features

- sessions: Start sessions with less context by listing some skills by name only, with a switch for claude.ai connectors (`2c8be68`)
- sessions: Hand any long-blocked build back, with separate output for .NET as well as cargo (`04037a2`)

### Fixes

- sessions: Stop a shell edit being missed when the after-command hook runs first (`5fa4a4b`)
- sessions: Report a build lock wait once when the CLI runs several of its hooks for one call (`e5256cf`)

## [0.19.0] - 2026-12-08

### Features

- sessions: Offer a long-blocked cargo build a separate target dir instead of waiting (`c563e10`)

### Fixes

- updates: Run the uv or pipx upgrade that cswap hands back on Windows instead of reporting a failure (`c624c0c`)
- sessions: Stop a build with its own cargo target dir waiting for the checkout's build lock (`4a333bf`)
- sessions: Let only commands in the same checkout make a shell edit ambiguous (`59f0ce6`)

## [0.18.0] - 2026-12-08

### Features

- sessions: Name other sessions' uncommitted files when a build or test fails (`7867a95`)
- sessions: Track edits made through Bash and PowerShell in the conflict guard's ledger (`c0db5b0`)

### Fixes

- sessions: Release the build lock after a build that rtk or the output filter rewrote (`1375e42`)

## [0.17.0] - 2026-12-08

### Features

- sessions: Warn about other sessions' uncommitted edits and run one build at a time per checkout (`c3176a9`)
- session: Pass extra hook groups in the inline settings (`345dfd4`)

### Fixes

- sessions: Count another session's edit made in the same second as the file's last commit (`6559a8b`)

## [0.16.0] - 2026-12-07

### Features

- sessions: Name sessions after their titles, answer held messages and run turns other sessions start (`42bdb29`)
- accounts: Remove a stored account from the Accounts page, after a confirmation (`89854b0`)

### Fixes

- sessions: Never end a turn before its result is read (`006c759`)
- chat: Use the present tense only for tool kinds still running in a run summary (`fa623af`)

## [0.15.0] - 2026-12-07

### Features

- sessions: Set or turn off the idle exit in Settings > Code, default 15 min (`2205a46`)
- sessions: Show messages sent between sessions, live and in history (`cca808d`)
- limits: Continue after a limit reset by default, with a checkbox to turn it off (`3495c5b`)
- proto: Read messages from other sessions and held-message frames (`34baec9`)
- limits: Hold the queue after a wrap-up and offer to continue at reset (`024a76b`)

### Fixes

- sessions: Close an unsent new session when switching to another folder (`28ecd1d`)

## [0.14.0] - 2026-12-07

### Features

- limits: Show when Claude is wrapping up past your usage limit (`91b4087`)
- ui: Add a Select all button for the changed files on the Git page (`86ff586`)

### Fixes

- improve: Retro suggestions from worktrees show under their project (`a4c8614`)
- settings: Stop the Permissions page freezing the window while it checks which rules are unused (`4d52cd0`)

## [0.13.1] - 2026-12-07

### Fixes

- ui: Drop the trailing ellipses that made button labels such as Commit look cut off (`79b1559`)
- ui: Expand tool input and output past the first lines, including on permission cards (`a80dd87`)
- ui: Show hook commands, permission rules, CLAUDE.md paths and branch details in full (`b753a43`)
- ui: Show the full text of a cut-off line when hovering it (`b303041`)
- ui: Search every settings page, not only the selected one (`0eb0c99`)
- ui: Stop reporting a crash when ccx stops a session process itself, such as on turning Worktree on (`d754ad9`)
- ui: Keep the Worktree button on new chats that are pre-warmed (`b4970de`)
- ui: Wrap long settings values left-aligned and show the legal notices as readable text (`d8bc203`)

## [0.13.0] - 2026-12-07

### Fixes

- ui: Centre the icons on home suggestion cards and task list rows with their text (`5eef2c7`)
- tasks: List tasks in the order they were worked and ask Claude to work them in order (`f3ebbcc`)

### Other changes

- settings: Turn read-dedup off by default (`aa00326`)
- remote: Run the new-session hook only in sessions with Remote Control on (`2210f0b`)

## [0.12.0] - 2026-12-07

### Features

- accounts: Offer to switch after running turns, and state what a switch costs (`a9d66a0`)
- hot: Restart into a rebuild without waiting for running turns (`8be385d`)
- settings: Disconnect and reconnect MCP servers from Settings > Plugins (`e81c50c`)

### Fixes

- tips: Stop suggesting /compact on a cold prompt cache (`ecc9c62`)
- handoff: Hand off without a note turn once the prompt cache has expired (`dea9540`)
- retro: Never suggest a retro for a session that already had one (`f3af7fa`)

## [0.11.0] - 2026-12-07

### Features

- chat: Show usage tips in the context panel, with a badge on the context chip (`96baa0f`)
- rebuild: Keep running sessions alive across a ccx rebuild (`4c267f8`)
- composer: Scroll through every command and file in the / and @ menus (`d88594b`)
- chat: Sort the context breakdown by share of the window (`04f4b37`)

### Fixes

- composer: Select words on double click and lines on triple click (`5e52dfe`)
- transcript: Stop repeating a streamed reply as a red error when the turn is flagged failed (`3bf8b3c`)

### Other changes

- session: Let a live claude process be handed to another ccx process (`66cf89a`)

## [0.10.0] - 2026-12-07

### Features

- queue: One cancel button that returns the queued message to the message box (`ed22adc`)

### Fixes

- remote: Keep sessions with Remote Control on running while idle (`a6300e4`)
- ui: Keep long text inside its box, with an ellipsis where it is one line (`ac8a7ba`)

## [0.9.0] - 2026-12-07

### Features

- handoff: Offer a fresh session when a task ends in a long one (`9ce2923`)
- speed: Record turn timings and summarise them in ccx speed-report (`0049fd8`)
- session: Time each turn's model, tool and waiting time (`d29b871`)
- chat: Show Run in background only on an expanded command (`2a67777`)
- log: Record what blocks the window after a session is closed (`35c0df3`)
- chat: Keep the current task list pinned above the composer (`70efac5`)
- settings: Change new-session defaults in Settings > Code (`a21cdbf`)
- filter: Shorten dotnet, pytest, Vitest and Jest output (`adc999a`)

### Fixes

- session: Give each unsent session its own message box (`6dc3a1f`)

### Other changes

- session: Rate limit redraws from parked sessions' code highlighting (`dd798d4`)
- session: Stop throttling the sessions you switch away from (`4833c64`)

## [0.8.0] - 2026-12-07

### Features

- alerts: Flash the taskbar and badge the tray icon while a session waits for you (`8a92384`)
- chat: Full context breakdown by category, as /context reports it (`3d38d5d`)
- chat: Show the task list card inside the chat instead of above the message box (`c9f074f`)

### Fixes

- config: Run hook dry runs through Git Bash, not the WSL launcher on PATH (`adc94c6`)

## [0.7.0] - 2026-12-07

### Features

- chat: Context breakdown card, compaction notices, and confirm before stopping an idle session (`2fa420c`)
- retro: Confirm before running a retro and let accepted proposals expand (`3ca5272`)
- settings: Add legal notices, per-page Docs button and a descriptive window title (`f6571f6`)
- session: Parse compaction events, track baseline context and label memory operations (`c5e7edc`)
- chat: Offer Run in background on a shell call after 20 s (V4.2) (`744154a`)
- tasks: Show a background task's full command in its view and row tooltip (`4669fe0`)

### Fixes

- accounts: Open Settings > Accounts from the auto-switch chip (`9d163f8`)
- session: Reap the process off the UI thread so closing a session no longer freezes (`4df23fd`)

## [0.6.0] - 2026-12-07

### Features

- tools: Add screenshot.ps1 preview harness running ccx against the mock claude (`ff83ce7`)
- session: Start an idle claude for a new empty chat before the first message (`a718129`)
- theme: Make the default pink a lighter pink (`c4578cc`)

### Fixes

- tasks: Tell Claude to update every task as it goes and finish the list (`42dcca5`)
- chat: Keep showing a running command as running when the turn did not start from a sent message (`65ed6b0`)
- ui: Center the spinner glyph in its box (`bfec19c`)

## [0.5.0] - 2026-12-06

### Features

- improve: Flag filtered output that had to be fetched again in retros (`6d3c773`)
- improve: Suggest a retro when other sessions keep getting in the way (`167772c`)
- ui: Ask for rebuild approval in its own modal again (`cc53fad`)
- chat: Show failed calls in the collapsed tool call summary (`47dc6f2`)
- tips: Show usage tips only for things the user can do differently (`618b8d1`)
- tips: Add usage tips for fast mode, Ultracode, effort, large context, thank-you messages and sleep polling (`698dc31`)
- ui: Redesign the Accounts and Git pages around cards (`ce11460`)
- discord: Fit session details on the card and keep the ccx description on hover (`3f2243c`)
- ui: Show placeholder layouts and spinners while data loads (`c32926e`)

### Fixes

- accounts: Stop the usage percentage from dipping before a window resets (`c68a074`)
- chat: Show file names instead of ellipses in the context panel's changes list (`70a142c`)
- chat: Hide the task list card once its tasks are done or the turn is stopped (`538c005`)
- accounts: Center the letter in the default profile picture (`6e5bd06`)
- chat: Center the notice icon vertically (`c015286`)
- efficiency: Tell Claude to read applicable docs in full and code before editing it (`49c402e`)
- chat: Show Claude's task list card by turning on the CLI's task tools (`2d8d7f5`)
- sidebar: Keep the scrollbar from covering the session search box (`7bb598d`)
- usage: Load the range picked while another load was running (`6f348a6`)
- settings: Mark terse replies as experimental (`48e99f9`)

### Other changes

- efficiency: Tell Claude not to poll with sleep and to keep tool output small (`c28bd52`)

## [0.4.0] - 2026-12-06

### Features

- ui: Scroll long diff lines sideways and expand long diffs (`0b3d641`)
- discord: Optionally show the current session in Rich Presence (`7ea5977`)
- retro: Suggest a retro when a session has enough friction (`01c1358`)
- ui: App notifications are toasts, rebuild is a question card, refused prompts are kept (`2f057cc`)
- theme: Add more accent presets, including hot pink (`e24f991`)

### Fixes

- accounts: Base the usage forecast on recent work and show both windows (`1bb927a`)
- settings: Stop tests from changing the real settings and checkpoint files (`f27d622`)
- retro: Remember reviewed sessions so a restart does not suggest them again (`ee52197`)
- retro: Import SessionSignals so the retro suggestion compiles (`e35e545`)
- chat: Trim whitespace around sent messages (`f514f18`)
- accounts: Locate mock-cswap by searching ancestor dirs of the test binary (`5c1ef90`)

## [0.3.0] - 2026-12-06

### Features

- Add prompt library, handoff, keep-warm, WSL support and transcript view (`9517734`)
- Suggest a lower or higher effort level in the effort picker from recent turns (`2568f3c`)
- Add S-V4 gate replaying real prompts with and without the terse append (`5c4c146`)
- Add terse-output spike measuring reply tokens with and without the V2.1 append (`521deb5`)
- Cancel the account sign-in wait and open the sign-in page in the browser (`081bd81`)
- Add speed-report time-breakdown scanner (V0.1, V0.2 CLI) (`9300de4`)
- Add quality-report scanner with hook audit and exact cargo summary lines (`4cf5f6a`)
- Finish X2, X3 and X7 (push, drafted commit messages, grouped search, branches page) (`81911f1`)
- Queue-fit forecast note and opt-in automatic retros on session end (`7d0e344`)
- Reject reasons for retro proposals and account reset/threshold notices (`4685ea5`)

### Fixes

- Undo CLI wrapper tags in every reader of user text, including the search index (`e52da22`)
- Show a slash command's saved session title as typed instead of its command-message tag (`30731f8`)
- Show a reloaded slash command as typed instead of the CLI's command-name tags (`f01a44e`)
- Keep background tasks alive across an account switch by restarting the session on the next message (`d148c75`)
- Count background tasks reported under a sub-agent so sessions don't show Idle (`b071924`)

### Other changes

- Stop the caret blinking after 5 s so an idle focused window stops redrawing (`564645e`)
- Stop the caret blink redrawing the window while it is minimised or unfocused (`66acae9`)

## [0.2.0] - 2026-12-06

First tagged release.
