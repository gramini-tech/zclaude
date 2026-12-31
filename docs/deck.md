# The deck: what cdeck is for

One person leads many coding teams on many machines. They see what each team does, answer what it asks, take over
when they want to, and trust what it reports without having watched it.

Everything in this repository serves that sentence. A change that serves none of the lines below is discussed before it
is built.

## Words

| Word        | Meaning                                                                                        |
| ----------- | ---------------------------------------------------------------------------------------------- |
| **Team**    | one session on one project, with its children: the lead you talk to and its members            |
| **Machine** | a computer of yours that runs the daemon                                                       |
| **Ask**     | a question, an approval or a plan that needs you                                               |
| **Deck**    | the one view over all machines, teams and asks; any of your machines shows it, none is special |

## What the deck does

1. **See.** Every machine with its load and free memory. Every team with its project, the item in hand, its open and
   closed counts and its last sign of life. What does not answer is shown with its age, never as current.
2. **Answer.** One inbox for all asks, longest wait first. Each says what led to it, what is recommended and what stands
   still meanwhile. The first answer wins, wherever it is given, and every other place shows it.
3. **Open a team.** The whole history and the live turn, as if you sat at that machine. Type, steer, stop, rewind.
4. **Give work.** A project, a brief, a machine. The deck proposes the machine with the most room; the
   project is cloned there when it is missing. A machine takes as many teams as its memory carries, and the others wait
   in line with what they were told. A main agent can do the same, by what the work needs; what it started is a team of its own on the deck.
5. **Check in.** A team's list, its last milestone and what it assumed without you, read from its log. No model is asked.

## Phases

| Phase | What exists at its end                                                                                             |
| ----- | ------------------------------------------------------------------------------------------------------------------ |
| 1     | every session on one machine is a team on one deck, whichever harness runs it: Claude Code, Native or an ACP agent |
| 2     | the same deck over all your machines, on a phone too, linked directly and encrypted                                |

Phase 2 adds machines to a screen that is already in use. It calls the same API over the network, so nothing in phase 1
may work only because both ends are on one machine. `deck_contract.rs` plays a deck on another machine and holds that, and
`machines.rs` runs the same over a real line between two.

## What it rests on

1. **What happened is the only truth.** A session is one numbered log that only its own worker writes. Status, cost, the
   open list and every card on the deck are worked out from it and stored nowhere.
2. **Wanting is different from happening.** Whoever wants something sends an order with an id. It counts when an event
   says so, and the same order twice has one effect.
3. **Your attention is the scarcest thing here.** A team says what it recommends, whether the choice can be undone and
   what it stops. What can be undone, it does, and marks it as assumed. Only the rest waits for you.
4. **Say what a thing is, never who made it or how it looks.** What a team shows is typed data; each surface draws it in
   its own way, and the plain words come from the same data.

Seven words carry the design: session, event, order, ask, block, pile and reading. Four families are open to new
members, and nothing else is: harnesses, tools, surfaces and drivers.

## What each machine keeps

Logs, credentials and code stay on the machine where the team runs. The deck stores the addresses of the machines and
how far it has read. Lose it, and any other machine shows the same deck.
