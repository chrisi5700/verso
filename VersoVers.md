# Vers
## An idle game for the agentic IDE

**Design draft 0.6 · Checked against Verso**

Open a .vers file while a build runs. Five Claudlets wear the same wizard hat. One feeds the furnace, two stand in line, one is buried in a book, and the fifth holds up a bell. Click the one with the bell and the IDE takes you to the conversation and worktree that need your attention.

Spend Timber earned from commits on a queue bench and Stardust earned from tokens on a wizard hat. Close the file for a month and nothing needs tending when you return.

## 1. How it fits into the IDE

The user picks a personal .vers file anywhere on their computer and points the IDE to it once, under Settings > Vers file. It lives outside of projects, so it never shows up as an uncommitted file. This world collects progress across projects, repositories and worktrees. The scene shows the chats of the project that is open, in all of its worktrees. Opening a different .vers file for a look leaves the selection unchanged.

Vers lives entirely inside a file editor. The user can open it in a tab, put it in a split or leave it closed. It adds no permanent strip, status icon, notification, sound or automatic focus change. A finished build never opens the game.

The user spends most of their time working normally. When they choose to look, the scene answers three questions at a glance.

- Who is working on what?
- Who is waiting, and for whom?
- Which conversation do I want to open?

Decorating is the idle game. Buy furniture that inhabitants use, arrange decorations on the grid and dress each provider in its own outfit. Every useful action, status and navigation shortcut works in the starter house. Nothing needs feeding, repairs or daily attention. The game never asks the user to run another agent, spend tokens, split a commit or change the order of work.

### Art direction

Vers uses **orthographic low-poly 3D** throughout the settlement, house and museum. The world should feel like a miniature diorama with the easy readability of isometric pixel art. Everything is built from simple shapes with plain colours and drawn on the graphics card. What stays is lit once with soft shadows; who moves is drawn on top, about 20 times a second, and only while the scene is on screen. Dark themes show the evening and light themes the day. Simple shapes, distinct silhouettes and quiet surroundings keep the inhabitants and their actions easy to follow.

In a narrow editor split, the user should still be able to tell who is at the furnace, who is next in line and who needs attention. In the museum, each exhibit should be recognizable from across the room, with finer details to discover up close.

## 2. Inhabitants

**The provider owns the appearance. Each open chat gets one inhabitant.** A chat in which nothing was written yet has none. Subagents are small versions of the same inhabitant that stay near the one they work for, and leave when they are done. Clicking one opens its tab. Five Claude chats produce five Claudlets wearing the same outfit. Changing the outfit updates all five and future Claude sessions. Models from the same provider share the wardrobe selection.

An open chat counts even when its tab is in the background. Finishing a turn frees the inhabitant to wander, fish, garden, bake or visit the museum. Starting a new turn interrupts the pastime immediately. A chat waiting for input, a rate limit or a scheduler slot keeps its distinct waiting pose. Clicking an idle gardener takes you straight back to that chat.

Closing a chat removes its inhabitant immediately. Only open chats count. Saved conversations in chat history have no inhabitants. When only blank chats are left, birds at the fountain and smoke from the chimney keep the settlement moving.

### Proposed cast

Names and visual directions are working concepts. Gemini is planned as a third provider. Each species should be recognizable in silhouette at normal editor size, even before clothing or color is added.

| Provider | Inhabitant | Character in motion |
| --- | --- | --- |
| Anthropic | Claudlet | A small, many-legged helper. Its feet keep shuffling for a beat after it stops in line. |
| OpenAI | Dot | A floating orb with two expressive eyes. It flattens under a heavy book and springs back when it closes. |


Personality comes from motion. There are no biographies, learned preferences, per-session inventories or histories of visited files.

### Finding a particular session


Hover or keyboard focus reveals the conversation title, worktree, branch and current activity. Show elapsed time, queue position and context usage only where the IDE already knows them. A click or keyboard activation focuses the matching conversation in its worktree. It never approves a request, changes a checked-out branch or alters the queue.

## 3. The starter house

A cozy cutaway workshop keeps the furnace, queue, work surfaces and resting places visible together. The first view should already feel furnished. Leave the clearest stretch of floor for the queue. Keep tall scenery behind inhabitants and give each station a distinct silhouette.

| Existing IDE signal | What the user sees |
| --- | --- |
| Thinking | The inhabitant sketches at a desk, pauses and studies the page. |
| Reading or searching | It opens a book or scans an index at the bookshelf. |
| Editing | It works at a bench with a tool in hand. |
| Scheduled process running | It tends the furnace. |
| Command outside the queue | It works at a small side table. The furnace is only for the queue. |
| Writing an answer | It types at the desk. |
| Waiting for its subagents | It stays with the small ones and watches them. |
| Waiting for the scheduler | It sits in the queue, in the order of the queue panel. That order changes when the user builds, moves a command or stars a worktree, so others can overtake it. |
| Failed, or stopped with news | It waits at the front with a flag, as it needs the user too. |
| Waiting for user input or approval | It raises a bell and holds it still while facing the camera until the request clears. |
| Context compaction | It packs papers into a bag. |
| Rate limited | It rests in a bed. Show a wake time only if one is known. |
| Open chat between turns | It sits, looks around or wanders a short distance and various other idle animations in the different buildings. |
| Activity unavailable | It remains present with a neutral badge. The tooltip says the activity is unknown. |

The furnace is a picture of the queue that Verso already has, and decides nothing. One heavy command runs at a time; one that the user lets run beside it has a small fire of its own. If another Verso on this computer has its turn, the furnace burns and says so. Use the same furnace for any long process the scheduler tracks. Vers never has to decide whether a command is a build, a test or a deployment. A job without an agent can appear as a labeled parcel so its place in line is still explained.

**When activities overlap**, keep the inhabitant in one place. A running job can continue as a marked furnace with its owner's badge while the agent does something else. A queued job can similarly hold its place with a parcel. A request for user input stays visible wherever its owner is. Multiple jobs never create extra copies of a session.

Short bursts of file reads should look like browsing a book. Avoid sending an inhabitant across the room for each event. Navigation and hover details follow the live session immediately, even while an animation finishes. With reduced motion enabled, use still poses and station indicators.

## 4. Buildings and grounds

The starter house sits on a **grid**. The user can arrange buildings, paths, trees, furniture and exhibits. A building can give an existing activity a new home or add a decorative scene. The user can switch back to the compact house at any time. In a narrow split, keep working inhabitants visible and collapse distant decorations first.

### Decorating the settlement

Choose Decorate to reveal the grid. Pick an item from storage or move an existing one. The preview shows its footprint, entrance and any blocked tiles. Rotate supported pieces, confirm the placement or cancel to restore the previous layout. Reject overlaps and placements that cut off access to a working station. Preserve room for the queue beside the forge. In normal viewing mode, clicking an inhabitant always opens its chat.

Store an entire building without losing its contents. Its furnishings and exhibits return to storage, and its activity returns to the starter house. Changing the layout never interrupts a real process.

### Building catalog

| Building | What happens there | Available from the start |
| --- | --- | --- |
| Workshop or forge | Agents operate a larger furnace. The queue runs along a covered bench outside. | Indoor hearth and waiting area |
| Library | Readers climb a rolling ladder or spread books across a long table. | Bookshelf and reading desk |
| Observatory | An agent searching the repository sweeps a telescope across the sky, if search is already distinguishable. | Bookshelf and index |
| Museum | Hang paintings, fill cases and arrange sculptures on plinths. Each plaque identifies a PR. | Collection album and starter displays |
| Tailor’s shop | A mirror and dress forms provide a place to preview provider outfits. | Wardrobe |
| Greenhouse | Idle inhabitants water flowers. The owner chooses plants and seasonal colors. | Window boxes |
| Bakery | An idle inhabitant kneads dough. A tray cools on the windowsill. | Kitchen nook |
| Tavern | Idle inhabitants share a table or play a quiet game of cards. | Common table |

The greenhouse never needs watering. The bakery produces no currency. Adding a forge cannot increase scheduler capacity. Removing a building returns its activity to the house immediately and keeps all purchases and collections intact.

Themes can tie the house and outbuildings together. A woodland cottage might have a copper cauldron and a log bench. A space station might have a reactor and a row of jump seats. Both show the same occupied slots, queue order and waiting requests. A Bavarian workshop, Japanese country house and medieval alchemist’s cottage are other possible sets.

## 5. The shop and progression

| Earned through | Currency | Spent on |
| --- | --- | --- |
| Output tokens recorded by the IDE, without what is read again from the cache | Stardust | Provider outfits, hats, accessories and alternate gestures |
| Commits by the user's GitHub account | Timber | Furniture, buildings, landscaping and architectural themes |

The file keeps the time up to which commits were counted, and the times of those around it. Neither the address of the user nor the folder of a repository is in the file; a repository is a fingerprint there. A Collect button adds the currency for newer ones; nothing is counted by itself. A commit counts once, also after a rebase or an amend, so the time it was written counts and not when it was last changed. Commits by others that were pulled do not count.

Both balances belong to the world. Tokens earned using one provider can pay for another provider's outfit. A purchase stays unlocked, and switching between owned items is free. Preview changes in the scene before buying. The shop is available only when deliberately opened.

Start with a small choice of free outfits and furnishings. Price the first purchases within reach of ordinary work. Avoid token targets, limited offers, streaks and rewards for choosing expensive models. Decide exchange rates after comparing a few typical light and heavy workdays. Never display a prompt suggesting how many more tokens to spend.

### What you can buy

The shop is the main way to play between turns. **Timber buys decorative furniture, functional furniture, buildings and landscaping. Stardust buys outfits, individual accessories and gestures.** Each item below is sold individually. Themes help the user find matching pieces, and any combination can share a room.

For example, while a build runs, spend 6 Timber on a runner and 12 Timber on a queue bench. Lay the runner in front of the hearth and put the bench alongside it. The two waiting Claudlets sit down in order. Spend 24 Stardust on a wizard hat, equip it on Claude and all five Claudlets wear it. The build continues uninterrupted.

The following prices illustrate relative costs. Currency earning rates and final prices still need balancing.

#### Decorative furniture and scenery · Timber

These pieces change the look of a space. Place them wherever they fit without assigning an inhabitant or an activity.

| Item | Price | What appears in the world |
| --- | ---: | --- |
| Woven runner | 6 Timber | A long patterned rug that fits beneath a queue or between museum displays. |
| Herb boxes | 8 Timber | A row of rosemary and lavender along a cottage windowsill. |
| Paper lanterns | 10 Timber | A string of warm lights above a doorway or garden path. |
| Alpine wall clock | 14 Timber | A carved wooden clock with a gently swinging pinecone pendulum. |
| Koi pond | 20 Timber | A garden pool with lily pads and bright fish circling beneath the surface. |

#### Functional furniture · Timber

Functional pieces give inhabitants something to use, change how a live activity appears or provide a place to display an exhibit. The starter house already shows every IDE state. Storing a replacement restores the corresponding starter furniture immediately.

| Item | Price | What it does |
| --- | ---: | --- |
| Queue bench | 12 Timber | The first two agents waiting for the scheduler sit in order. Others line up behind them. The next agent rises when its turn arrives. |
| Drafting table | 14 Timber | A thinking inhabitant unrolls a plan and sketches with a ruler at this desk. |
| Brass typewriter | 16 Timber | An editing inhabitant types at the workbench and occasionally returns the carriage. |
| Chess table | 18 Timber | Two idle inhabitants can play a game. Either can leave midgame when its chat resumes. |
| Glass display case | 20 Timber | Holds a small PR artifact and its plaque in the house or museum. Storing the case returns the exhibit to the album. |
| Copper cauldron | 24 Timber | Replaces the furnace. An inhabitant stirs a bubbling brew while a scheduled process runs. The flame still indicates an occupied slot. |

A functional piece can be used as soon as it is placed. New idle activities are purely for fun. A second bench adds seating, and a larger cauldron changes the scene. Neither changes the scheduler.

#### Outfits, accessories and gestures · Stardust

Try an item on a provider in the wardrobe. Preview complete outfits together or mix individual pieces with clothing already owned. Equipping a purchase applies it to every current and future chat for that provider.

| Item | Price | What the user gets |
| --- | ---: | --- |
| Red wool scarf | 10 Stardust | A neck accessory with oversized tassels that trail behind a moving inhabitant. |
| Magnifying glass | 16 Stardust | A reading gesture that brings the inhabitant close to the page to inspect a line. |
| Wizard hat | 24 Stardust | A floppy, star-stitched hat that dips when the wearer bends over a book. |
| Stationmaster outfit | 36 Stardust | A peaked cap, navy jacket and pocket watch. The wearer checks the time while queued. |
| Alpine baker outfit | 40 Stardust | A flour-dusted apron and rolled cap. The wearer brushes flour off the apron between turns. |
| Court astronomer outfit | 48 Stardust | A crescent crown and embroidered cloak. The wearer traces a constellation while thinking. |

Outfits leave activity cues visible. A stationmaster waiting for approval still faces the camera and holds up the bell.

#### Buying, placing and reusing items

1. Open the shop from the .vers editor. Each listing shows the price and currency, ownership status and a preview. Functional furniture also shows which activity uses it.
2. Preview furniture on the grid or try clothing on the chosen provider. The preview can demonstrate a queued agent or a thinking pose even when no live chat is in that state. Cancelling leaves the scene and balances unchanged.
3. Confirm the purchase once. Deduct the displayed price and add the item to storage or the wardrobe. Place or equip it immediately, or save it for later. If the balance is too low, keep the preview available and disable purchase.
4. Move, store and reuse owned items for free. A provider with five open chats pays the same outfit price as one with a single chat. Reopening the world restores the purchases, layout and equipped outfits.

### Achievements

Achievements unlock cosmetics quietly. The collection shows earned items when opened. Use cumulative counts or high-water marks already available from the IDE. No file paths, command text, message contents or per-agent histories are needed.

| Proposed achievement | Trigger | Keepsake |
| --- | --- | --- |
| Hello World | First observed commit | Welcome mat |
| Multithreading | Five simultaneous sessions | Jester hat |
| Tower of Babel | Three providers active together (needs Gemini) | Globe |
| Ship of Theseus | 100 context compactions | Model ship |
| The Waiting Game | 24 cumulative hours of scheduler waiting | Folding chair |
| Bookworm | 10,000 file openings, repeats included | Reading glasses |
| Industrialization | 1,000 executed commands | Brass smokestack |

Thresholds are illustrative. Omit an achievement if its signal would require extra monitoring.

## 6. The PR collection

Every collected pull request becomes one physical exhibit. The object catches the eye. Its plaque tells visitors what the developer built. A rare painting might hang in the entrance hall, while a humble fossil occupies the place of honor because its PR finally resolved a bug that took weeks to reproduce.

### Example exhibit

> **Fixed memory leak caused by holding space bar for too long**  
> *Mona Lisa · Rare painting*  
> [Repository and PR number] · [GitHub author] · [Written with, if the text says so]

The PR title is the artwork's displayed title. The original artwork name appears as a secondary catalog label. Selecting the exhibit reveals the PR description, author, the agent named in its last line, status and a link to the original PR. Long titles can wrap on the plaque and are always available in full on inspection.

### How a piece is assigned

Use the hosting service, stable repository identity and PR number to determine the piece. The same PR yields the same result across installations using the same catalog version. Revisiting it, changing its title, merging it or switching worlds cannot reroll its appearance. Record the assigned design and catalog edition with the PR so future additions leave existing collections intact.

| Family | Examples | Possible rare variants |
| --- | --- | --- |
| Paintings and prints | Portrait, landscape, still life, famous public-domain painting | Gilded triptych, moonlit interpretation, ornate miniature |
| Sculpture | Marble bust, carved animal, bronze figure | Veined stone, translucent glass, moving mobile |
| Natural history | Fossil, mineral cluster, pressed flowers | Opalescent crystal, amber inclusion |
| Crafted objects | Mechanical orrery, bottled ship, ceremonial sword | Moving planets, illuminated sails, enamel inlay |

Rarity is a visual surprise independent of PR size, token count, review outcome or author. It confers no benefit. Two PRs can yield similar artwork and still deserve separate entries. There is no trading, dismantling or combining duplicates.

### Inside the museum

Select the museum entrance to step inside a dedicated gallery. The first view shows the room exactly as the user arranged it. Paintings hang on walls, sculptures stand on plinths and small objects sit in cases. Each piece displays its own artwork, materials and variant details at room scale. Visitors can recognize a painting and admire the collection with every menu and plaque closed.

Use the same grid and decorating controls as the house. Here the items to arrange are PR exhibits. Hang a row of paintings representing a series of related changes, or give one favorite sculpture the center of the room. Selecting a piece in viewing mode opens a close-up with the PR title on its plaque. Dismiss the close-up to return to the same spot. Leave through the exit to return to the settlement.

### Storage and curation

The starter house includes a collection album, a wall and a shelf. Every new piece goes directly into storage with no capacity limit or claim step. No exhibit takes over a display automatically. The museum adds room for a curated gallery.

1. Open the album and browse thumbnails with their PR titles. Search by title or filter by repository, author, family, rarity, favorites and display status.
2. Select a piece to inspect the PR. Mark a favorite independently of rarity or display status.
3. Choose a compatible surface. Paintings snap to wall slots. Objects occupy shelves, cases or floor plinths. Preview the piece and its plaque together.
4. Confirm to place it. A displayed piece remains listed in the album with its location. Moving it relocates the original. Replacing it returns the previous occupant to storage.
5. Select any displayed piece to inspect the PR without entering decorating mode. Removing a display or the museum itself always preserves the collection.

A proposed gallery view hides decorating controls and lets the user show the exhibit and its plaque together. Keep descriptions and direct links behind explicit inspection so the user can choose what to show on screen.

### Collection scope

Collect the PRs whose GitHub author is the user, including those that agents opened for them, drafts, and ones closed without a merge. Verso does not read closed ones yet. To import an earlier achievement, select an existing PR in the IDE’s branch view and choose Add to collection. Show the resulting piece in the album so the user can place it immediately or leave it in storage. If already collected, open the existing piece and show its location without moving it.

Repeated observations refresh metadata on the same entry. Use only information the IDE already receives. No background polling, review analysis or test inspection. The agent comes from the line that it leaves in the description, such as "Generated with Claude Code". Without one the plaque names only the author.

PR titles and descriptions can contain private project information. The personal world file may contain that text. Sharing a screenshot of a gallery and handing someone the entire file expose different amounts of information.

## 7. What the .vers text describes

The file is a text based (JSON, YAML, etc.) description of a world. Opening it renders that same world.

- **World and appearance.** The world's name, format version, theme, grid positions, footprints, orientations, furnishings and building selections.
- **Wardrobe.** The current outfit and animation choices for each provider.
- **Progress.** Currency balances, purchased furniture and outfits, stored items, other owned cosmetics, aggregate counters and earned achievements.
- **Collection.** PR records, explicit credits, assigned designs, catalog editions, favorite flags and exhibit placements. Stored pieces have no placement.

Live sessions, queue positions, animation frames and current worktree focus come from the IDE. They disappear from the scene as soon as they cease to apply. The file contains no conversation transcripts, command logs or file visitation history.

The IDE remembers the selected file path as a personal setting. Only the selected world receives progress, whether its editor is visible or closed. The IDE can batch small changes without running the scene in the background. Two views of the same file share progress, and so do two windows of Verso, which take turns to write it. Switching the selected file leaves previous earnings in the original world. Preserve external edits before applying pending changes.

### How it is drawn

- Models are .glb files and shaders are .wgsl files, both in `crates/verso-vers`. Blender and Verso open the models. Each item, garment, building and work of art is a file of its own, with an entry in `models/catalog.toml`. `models/README.md` says how to change and add them. With `VERSO_VERS` set to the folder of the crate, models and shaders are read again whenever they are saved.
- The graphics card draws. GPUI cannot show a texture of ours on Linux and Windows yet, so each picture is copied back. Only `surface.rs` knows about that.
- What happens is plain functions that fill plain lists: parts that are drawn, and bodies that throw shadows. There are no objects with behaviour and no library for it.

### What is there so far

- **Buildings.** The house and the museum, which costs 40 Timber. Each is shown by itself, with a tab for each above the scene. There are no grounds around them yet.
- **Rates.** One commit is 1 Timber, and 50,000 output tokens are 1 Stardust. A new world begins with 20 of each. The first Collect reaches back 7 days.
- **Collect** also asks GitHub for the pull requests that the user opened in this repository, closed ones included, and puts them into the album. It does so only when pressed.
- **Keepsakes.** A welcome mat for the first commit, a model ship for 100 commits, reading glasses for 10 pull requests and a jester hat for five chats at once. Those of the list above that need counts Verso does not keep are left out. The folding chair is sold instead.
- **Placing.** R or the right mouse button turns, Del stores and Esc cancels. What is in the way is shown in red, with the room that it keeps for its users.
- **What furniture is for** is shown by icons in the shop and the storage, and by words when the mouse is over it. Both come from the marks in its model.
- **The user's world** is the one set under Settings > Vers. Any other can be looked at and decorated, and collects nothing.

## 8. Steps

1. **The look.** An empty .vers file shows the furnished house with Claudlets, Dots and their small ones. They play through what agents will do. If they are not endearing, the project ends here.
2. **Real agents.** Everybody in the house is an open chat and does what it does. Hover says who it is and a click leads there. Settings > Vers file.
3. **The game.** Timber and Stardust, the shop, the grid, storage and a few achievements.
4. **The collection.** Pull requests as exhibits, and the museum.

### Checks for steps 2 to 4

- Preview a runner and cancel. Buy the runner and queue bench with 18 Timber. Verify both placements, the unchanged Stardust balance and the seating order. Store the bench mid-queue and verify that the same agents are still waiting in order.
- Buy the wizard hat for 24 Stardust and equip it on five open Claude chats. Verify a single charge, unchanged Timber and an unchanged Dot outfit. Reopen the world and re-equip the hat for free.
- Try to buy an unaffordable outfit. The preview remains available and neither the wardrobe nor the balance changes.
- Open the world halfway through a long process. The occupied slots and waiting order are immediately correct.
- Run five Claude sessions in the same outfit. Identify and open the correct conversation and worktree for each.
- Let a queued job start or get cancelled while watching. The line updates without a stale inhabitant or phantom job.
- Close the editor, work normally and reopen it in two views. Progress appears once. No game UI has appeared elsewhere.
- Switch from a starter hearth to a forge and back during execution. The same jobs and queue remain visible.
- Revisit a PR after its title changes. One updated artifact remains, with account and agent credits kept separate.
- Leave the world untouched for a month. Every item is still there and nothing requires attention.
- Leave a chat open between turns. Its inhabitant can wander into the greenhouse and is still clickable. Start another turn and watch it return to work.
- Earn progress in two repositories. Both contribute to the selected file. Inspecting a second file leaves it unchanged.
- Place a rare painting on a museum wall. Rename the PR, reopen the world and verify that only the plaque changes. Store the museum and recover the same painting from the album.
- Attempt to block the only route to the furnace. The placement preview explains the conflict and preserves the working layout.
- Close a chat and verify that its inhabitant disappears immediately. After closing the last chat, only ambient activity remains.
- Import a historical PR twice. Verify that the second import selects the original piece and preserves its placement.
- Enter the museum, hang a painting and place a sculpture. Leave and reenter. Both pieces should be visible in their chosen positions before opening the album or selecting a plaque.
