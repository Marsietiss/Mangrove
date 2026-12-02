# Zero-copy swarm coordination

Modelled on the public swarm-map example (pequalnp.com/pnp#map): units of work on a board by
program and status, a shared map of states, an explicit dependency relation, time-bounded
leases, and one central judge. Adapted to this repo's standing rules.

## Units and states
Each unit of work (a lever, a count, a proof) carries one state:
- CHECKED: measured on our rig or code-verified (see zero-copy-findings.md).
- CONJECTURE / UNCHECKED: open, see zero-copy-open-problems.md.
- AGENT AT WORK: a leased agent is building/reviewing it now.
- REFUTED / RULED DEAD: see zero-copy-graveyard.md, with the reason.
Dependencies between units are explicit (e.g. the settle cure rests on OP-2 causal value and
OP-3 compare count; the pool alias rate rests on OP-5 gate fix). A unit is not "done" until its
resting rungs are checked.

## Lanes and leases
- One integrator (MAX) merges ports into ONE exe and runs ONE A/B; agents design/build/test/
  review and hand back, and NEVER launch or wait on a game run.
- Each agent holds a lease on its own worktree/branch (time-bounded exclusive claim); no two
  agents edit the same worktree. Builds go through the compile lock; a measured run gates the
  lock so no cargo runs during it. One game at a time.
- Independent review (two lenses: contract/correctness and cost/evidence) before any
  memory-holding run; must-fail controls and positive canaries required; default-off switches.

## One judge, public record
- Many agents, one judge: the integrator reads the diffs and the matched-draws A/B and issues
  the verdict; a refute's "do not build" is a cost/risk verdict (I_Lim), never an impossibility.
- Every real state change is appended to the shared board (WORKBOARD) and published here:
  findings (checked), open problems (conjecture), graveyard (dead + why). Negative results are
  published, not discarded.
- Limitation classes are mandatory: H_Lim (proven hardware), I_Lim (implementation),
  U_Lim (understanding). Never present I_Lim/U_Lim as hardware impossibility.

## Publishing
- Public pushes are scrubbed: neutral console wording, no title names, kit text, local paths
  or personal handles; functional identifiers the public base already keeps are retained.
- Port plans and technique-port details stay internal (not posted to upstream issues); the
  public repo carries findings, open problems, graveyard and coordination, not donor port plans.