---
name: trello-cards
description: How to write, edit, validate and close a Trello card. Use it before you create or edit any card, turn an idea into a task, write acceptance criteria, tick them, or move a card between lists. Only for a project whose learnings file has a Trello line.
---

# Trello cards

A card is either an **idea** (not defined yet) or a **user story** (there is a plan that the user approved). Nothing in between: with no agreed plan it is an idea.

Write the cards in the language of the user, short and without jargon. If the repository is public, nothing private from a card goes to it.

## Every card

- **Look first** that it does not exist, also under another name. Edit the one there is.
- **Assigned to the user, always.** The user is who `trelloReadMember` `get_me` returns.
  - If `trelloWriteCard` offers an action to add a member, use it.
  - If not, a rule of the board does it. After you create the card, check with `trelloReadMember` `list_by_card`. If the user is not there, tell them once for each board to create it in Automation > Rules: `when a card is added to the board by anyone, join the card`. The user has to create it: it adds whoever made the rule.
- **Title**: the result, in a few words. Not "fix", "improve" or the name of a file alone.
- **Editing**: change only what was asked. Read the card first: the user may have written on it. Never erase their words.
- Tell the user the link of the card that you created or changed.

## An idea

List: Ideas. What the user said, without adding a solution, criteria or details that they did not give. Translate the headings to their language.

```markdown
**The idea:** what they want, in one or two lines.
**What for:** what it would improve. If they did not say it: "not defined".
**To define:** one to three questions whose answer would change what is done.
```

## A user story

Lists: from To do on. Only with a plan that the user approved.

```markdown
## Story
As <who>, I want <what>, so that <benefit>.

## Problem
What happens today and whom it affects, with the evidence: a number, an error, how to reproduce it.

## Agreed solution
What was decided in the plan and why, in a few lines. Not a list of files.

## Out of scope
What it does not include, if someone could expect it.

## Links
Issue, branch, pull request.
```

- "Who" is a real person that gains something, never "as a developer" by default.
- A bug is a story too: how to reproduce it goes in Problem.
- The criteria do not go in the description: they are a **checklist** named "Acceptance criteria", in the language of the user.

### Acceptance criteria

From 3 to 7, and **never more than 10**. If you need more, the story is too big: propose to the user how to split it, each part useful by itself.

Each criterion:
1. **One result.** If it has two that could fail separately, it is two criteria.
2. **Passes or fails**, with no opinion. Numbers and visible behavior, not "fast", "easy" or "correctly".
3. **Says what is seen from outside**, not how it is built.
4. **Can be checked by us**, and you know how before you write it.
5. **Belongs to this story.** What is asked of all of them (tests pass, it was reviewed, it is merged) is in "Done", below.
6. **Would be missed.** If you delete it and nobody would notice a bad result, delete it.

Together they cover the main case and, if there is one, what happens when something fails or is at the limit. Someone who reads only the criteria knows if the problem was solved.

| Bad | Good |
|---|---|
| The search works well | Searching part of a name shows only the clients that contain it |
| It loads fast and shows an error if it fails | Two criteria: "The list appears in 2 seconds or less with 500 clients" and "Without connection it shows a message and a button to retry" |
| Use an index in the database | The list appears in 2 seconds or less with 500 clients |
| The tests pass | (it is in "Done" for every story) |

Show the story and its criteria to the user before you create it. If they already asked for the work and nothing is left to decide, create it and show the criteria in the same message, so that they can correct them.

## From an idea to a story

1. Settle with the user what is to define, and agree on the plan.
2. With their OK, turn **the same card** into a story. First copy the text of the idea to a comment.
3. Create the checklist and move the card to To do, or to In progress if it starts now.

## Validate with the criteria

- The task of the worker and the one of the verifier carry the criteria of the card, word for word, as what must be true at the end. For the verifier it is a closed list: PASS or FAIL for each one.
- **Tick a criterion only with evidence that you or the verifier saw**: a command, a measurement, a capture. The report of the worker is not evidence. A tick that stops being true is removed.
- When you validate, leave **one comment** with a line for each criterion: what was checked and what came out. Also what could not be checked.
- What only the user can check stays without a tick: ask them for it.
- If a criterion was wrong or something changed, **the user decides**. Edit it and say in a comment what it said before and why it changed. Never adapt a criterion to what was built.

## Done

A story goes to Done when all of this is true:
- every criterion is ticked, with its evidence in a comment;
- the checks of the project pass;
- it was reviewed as the risk asks;
- it is merged, with the commit or pull request in Links.

If a criterion is missing, it stays in To review, and the user knows which one and why.
