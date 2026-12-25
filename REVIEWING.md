# Reviewing a submission

For human and AI reviewers of pull requests to this registry. The rules behind it are in
[MOD-POLICY.md](MOD-POLICY.md).

A submission is listed once it passes the safety, policy and integrity checks, even if it is very buggy. You don't
test that a mod's features work.

## Procedure

1. Read the entry, the check report and the source (a native mod's source gets a security review).
2. Fix what a small change to the submission fixes: a field of the entry, the icon's shape, the order of versions, a
   missing link, staging a file. Push the change to the pull request and say in a comment what you changed. Don't
   send it back to the author for these.
3. Check what is left against the blocking list below. If nothing on it applies, merge. Bugs, gameplay edge cases,
   polish and features that don't work may go in a comment; they never hold the merge.
4. If something on the list applies, block, and name the item and the exact file and line.

So a verdict is one of two things:

- **merge**, with optional comments;
- **blocked**: one item from the list, at the exact file and line, for example
  `blocked: hidden network or data access, src/net.rs:42`.

## The blocking list

This list is complete. Anything not on it does not block.

1. Harmful or malicious code.
2. Hidden network or data access.
3. Missing copyright or licence attribution, or a licence the policy doesn't accept.
4. Mojang data.
5. A break of the cheat rule ([MOD-POLICY.md](MOD-POLICY.md#cheats)):
   - the mod is presented as a cheat or hack, or is built to get past an anticheat or hide/block server opt-out;
   - a server-opt-in feature (X-ray/ESP, aimbot/aim assist, survival movement or reach cheats, combat automation,
     or item duplication/protocol exploits) stays on where a server has not allowed it;
   - a tier 3 feature that changes gameplay or input starts enabled and can also work without host opt-in.
     Check each feature separately, including modes a player can enable manually on other servers.
   - a tier 3 utility lacks the required multiplayer warning. Fix a missing warning under step 2.
   How a mod handles server opt-in or opt-out is not standardised yet, so don't block over how it is built.
6. Hashes that don't match the files, or files that aren't staged (and that you can't stage yourself, step 2).
7. Broken packaging, or a native mod without its author's [exact-SDK build proof](README.md).
   Review the evidence provided. Authors don't need to set up a separate CI workflow.
8. Failing automatic checks (that a small fix from step 2 doesn't cure).

A "changes requested" review for a bug is a reviewer error: dismiss it and merge.

The policy also says the Horizon project may refuse or remove any project. That is a maintainers' decision, made
outside review. It is never a review verdict.

## Examples

- **A host installs a world editor that gives LAN guests edit commands.** The host has opted in. Edit limits,
  permissions and controls are up to the mod author. Don't request another toggle or a permissions redesign.
- **A client includes a placement helper.** Check if it works on servers that haven't enabled it, even if the
  mod also has server code. If it does, it must start off. A manifest label alone can't establish this.
- **A world-edit mod whose undo leaves some blocks behind.** That is a bug. Merge if the checks pass.
  Only comment if you have useful new information for the author.
- **An icon that isn't square.** Crop or pad it yourself, push it to the pull request, comment "made the icon
  square", and merge.
- **A mod that sends the player's session or files to an address its page doesn't mention.** Blocked: hidden network
  or data access, at the file and line that make the call.

## Texture matches

The check summary compares PNGs in new native and content mod packages against Minecraft 26.4.1.
An otherwise eligible automatic native update repeats this check on the verified staged file. A match
or an incomplete scan leaves it for a reviewer. Look at both images and their provenance before deciding.
Similar buttons, particles and basic shapes can match by accident. A clean scan cannot establish ownership.

The scanner compares decoded pixels and repeated colour patterns, including transparent borders and
integer nearest-neighbour scaling. For small textures it also looks for 75% identical visible pixels.
Approximate recolours need at least 95% mask overlap and strong brightness or palette agreement.
Fully filled squares often have similar borders, so only exact, palette and partial comparisons apply
to them. Exact matches require five visible pixels and at least two visible colours. Other comparisons
require at least 16 visible pixels on a canvas of at least 32 pixels. A palette with more colours than
half the visible pixel count needs at least four distinct colours that each repeat. The scanner does
not search inside larger atlases or animation strips for individual copied tiles.

Run `python3 -I scripts/texture_review.py path/to/package.hmod` with NumPy and Pillow. Exit 42 means
review the matches. Other nonzero exits mean the scan was incomplete. The pinned client download
from Mojang stays in memory. Keep the reference images and matching data out of logs and artifacts.
