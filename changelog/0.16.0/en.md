# 0.16.0

## New features

- Local notebook with in-place insertion, editing and removal. Each note updates its own character count.
- Scripts can inspect `node.isConnected` and `node.contains(other)` to check a node’s place in the tree.

## Fixes

- Removing a focused control clears focus. Updating another row preserves the active editor’s draft and selection. Mutations completed before a script error reach the window.
- Clicks on text target its element. Subsequent listeners on the same node still run after `stopPropagation()`.
