/-
  ZeroCopy.lean

  A Lean 4 formalization of the zero-copy title-memory model and its contract
  set (rule ids PB-1..22, with the platform axiom ids MEM / WT / CP / GX / LD).
  Neutral names only: "title" = the guest program, "card" = the GPU, "host" =
  the translation layer. No platform text is reproduced; rule ids are our own
  contract ids.

  Status legend (see LEAN-FORMALIZATION-1.md and LEAN-CORE-REVISION-2.md):
    PROVED    = a theorem with a checked proof.
    AXIOM     = a hardware limit, labelled H_Lim (assumed, not derived).
    CONJECTURE= an implementation / understanding limit, labelled I_Lim / U_Lim,
                explicitly marked `sorry`, OPEN, never claimed proved.

  Verification levels (this file establishes AT MOST L1-L4):
    L1 = Lean kernel acceptance (the proof is mathematically valid).
    L2 = axiom audit (no unauthorized assumptions; see Audit.lean).
    L3 = vacuity / mutation tests (the spec distinguishes correct from incorrect).
    L4 = console contract correspondence (the model represents the guarantees).
    L5 (implementation refinement) and L6 (hardware canaries) are NOT established
    here. Nothing in this file is a verified implementation.

  REVISION 2 (2026-12-02): answers eight source-inspection defects F1..F8.
    F1 the acceptance predicate is now an EXECUTION-ORDERING predicate over an
       event ladder (`ContractAccepts`); byte equality is a SEPARATE property
       (`BoundaryBytesCorrect`) that can never substitute for ordering.
    F2 the fixed-segment `CopyTrace` bakes consumption-last; the new `Ladder`
       has INDEPENDENTLY ordered submit / consume / done positions. The old
       `legalWriteTrace` exemplar placed completion BEFORE consumption (it is
       itself premature completion); it is kept only as a legacy byte-level
       witness and the defect is documented, not silently replaced.
    F3 `waitSignal` is guarded (`Enabled` / `ValidRun` / `stepGuard`): a wait on
       an unsignaled signal is not a valid execution and cannot advance.
    F4 `State.cardMem` is the card-visible memory, distinct from host `mem`;
       `copyExec` reads `cardMem`. Visibility needs a real coherence hypothesis
       (`CoherentSrc` / `VisibilityHyp`) and is NOT rfl.
    F5 `CompletionSafe` now requires the relevant completion to be CAUSED BY
       actual consumption (no done signal before the read), so premature
       completion is rejected even with zero intervening writes.
    F6 `snapCreate` copies source bytes into the snapshot backing at submit;
       `snapCreate_eq` proves the snapshot equals the source at creation; an
       uncreated zero-initialized backing FAILS snapshot correctness.
    F7 `BookCoverage` is a concrete predicate over the ladder; the prevention
       MECHANISM is an explicit dischargeable hypothesis (I_Lim), never an
       axiom of impossibility. The empirical coverage gap stays a U_Lim sorry.
    F8 `RelevantDone` is concrete (caused by consumption AND the title keys
       reuse on it); `vacuity_canary` proves the OLD existential form trivial.

  Core Lean only (no Mathlib, no Batteries): the file checks with `lean` alone.
-/

namespace ZeroCopy

/-! ## 1. Backing identity, addresses, views, homes (PB-1, PB-2, PB-4, PB-19) -/

/-- A physical page is identified by (section, section generation, 64 KiB page
    offset). A guest virtual address is only a view of a backing (PB-1). -/
structure Backing where
  sec : Nat
  gen : Nat
  off : Nat
  deriving DecidableEq, Repr

/-- PB-1: backing identity is exactly the triple. -/
theorem pb1 (b1 b2 : Backing) :
    b1 = b2 ↔ b1.sec = b2.sec ∧ b1.gen = b2.gen ∧ b1.off = b2.off := by
  cases b1; cases b2; simp [Backing.mk.injEq]

/-- PB-4: a generation change (destroy/recreate, unmap/remap, page replacement)
    makes a different backing even at the same section and offset. Handle reuse
    never turns an old home into a new backing. -/
theorem pb4_gen (sec off g1 g2 : Nat) (h : g1 ≠ g2) :
    Backing.mk sec g1 off ≠ Backing.mk sec g2 off := by
  intro he
  injection he with _ hg _
  exact h hg

abbrev Addr := Nat
abbrev Byte := Nat

/-- Where the canonical bytes of a live page live.
    `watched` = host-private write-watched memory (CPU dirty tracking works).
    `card`    = device-local placed memory (DMA writes bypass the CPU dirty bit).
    `heap`    = host placed heap opened for DMA (also bypasses the CPU dirty bit).
    The placement strategies onion / garlic / ring / pool resolve to these homes;
    the home is keyed by backing, never by address (PB-2, PB-3). -/
inductive Home
  | watched
  | card
  | heap
  deriving DecidableEq, Repr

/-- Only host-private write-watched memory is tracked by the CPU dirty bit. -/
def Home.cpuTracked : Home → Bool
  | .watched => true
  | .card => false
  | .heap => false

/-- A view maps an address to the backing it shows (possibly none). -/
abbrev View := Addr → Option Backing

/-- PB-2: every alias of one backing names one canonical home. The home seen
    through any address of a page is the same, because the home is keyed by the
    backing, not by the address. -/
def homeAt (home : Backing → Option Home) (v : View) (a : Addr) : Option Home :=
  (v a).bind home

theorem pb2 (home : Backing → Option Home) (v : View) (a1 a2 : Addr) (b : Backing)
    (h1 : v a1 = some b) (h2 : v a2 = some b) :
    homeAt home v a1 = homeAt home v a2 := by
  simp [homeAt, h1, h2]

/-- PB-19: overlapping views that share a backing resolve the same bytes. -/
def bytesAt (mem : Backing → Byte) (v : View) (a : Addr) : Option Byte :=
  (v a).map mem

theorem pb19 (mem : Backing → Byte) (v : View) (a1 a2 : Addr) (b : Backing)
    (h1 : v a1 = some b) (h2 : v a2 = some b) :
    bytesAt mem v a1 = bytesAt mem v a2 := by
  simp [bytesAt, h1, h2]

/-! ## 2. State, events, and the step semantics

    F4: `cardMem` is what the card ACTUALLY reads, distinct from host `mem`.
    The explicit coherence mechanism is the `sync` event (publish host bytes to
    the card-visible side). A title store updates host `mem` only; it reaches
    the card only after a `sync` (or a DMA / copy / snapshot-creation that writes
    the card side). This makes stale-backing flights expressible, so visibility
    is a real hypothesis, not a definitional equality. -/

/-- Function update (core-only replacement for a finite map). -/
def upd {α β : Type} [DecidableEq α] (f : α → β) (a : α) (v : β) : α → β :=
  fun x => if x = a then v else f x

theorem upd_same {α β : Type} [DecidableEq α] (f : α → β) (a : α) (v : β) :
    upd f a v a = v := by
  simp [upd]

theorem upd_ne {α β : Type} [DecidableEq α] (f : α → β) (a b : α) (v : β)
    (h : a ≠ b) : upd f a v b = f b := by
  simp only [upd]
  split
  · rename_i hb; exfalso; exact h hb.symm
  · rfl

structure State where
  mem      : Backing → Byte          -- host-visible bytes
  cardMem  : Backing → Byte          -- F4: what the card actually reads
  dirty    : Backing → Bool          -- CPU write-watch dirty bit per page
  home     : Backing → Option Home   -- canonical home per live page
  view     : View                    -- address -> backing
  signaled : Nat → Bool              -- completion signals told to the title
  retired  : Nat → Bool              -- GPU fence edge of a flight
  landed   : Nat → Bool              -- CPU landing edge of a flight (PB-7)

def init : State where
  mem      := fun _ => 0
  cardMem  := fun _ => 0
  dirty    := fun _ => false
  home     := fun _ => none
  view     := fun _ => none
  signaled := fun _ => false
  retired  := fun _ => false
  landed   := fun _ => false

/-- The events of the model. A queued copy is split into its record (at the
    submit call) and its execution (the card reading the CARD-VISIBLE memory),
    which is the heart of PB-18. `sync` is the explicit coherence mechanism
    (F4); `snapCreate` is the snapshot-creation event (F6). -/
inductive Event
  | titleWrite (b : Backing) (v : Byte)   -- CPU store through a view (host side)
  | titleRead  (b : Backing)
  | dmaWrite   (b : Backing) (v : Byte)   -- GPU DMA write, bypasses CPU dirty bit
  | gpuRead    (b : Backing)              -- GPU read-at-execution (live)
  | copyRecord (src dst : Backing)        -- queued CopyBufferRegion recorded
  | copyExec   (src dst : Backing)        -- the card performs the copy: reads cardMem src
  | land       (b : Backing) (v : Byte)   -- a declared landing writes host bytes
  | signal     (n : Nat)                  -- a completion signal is told
  | waitSignal (n : Nat)                  -- the title waits for a completion signal
  | flush      (bs : List Backing)        -- write-watch flush: clears dirty bits
  | retire     (f : Nat)                  -- GPU fence edge of flight f
  | cpuLand    (f : Nat)                  -- CPU landing edge of flight f
  | sync       (b : Backing)              -- F4: publish host bytes to the card side
  | snapCreate (src dst : Backing)        -- F6: create a private snapshot at submit
  deriving DecidableEq, Repr

def step (s : State) : Event → State
  | .titleWrite b v => { s with mem := upd s.mem b v, dirty := upd s.dirty b true }
  | .titleRead _    => s
  | .dmaWrite b v   => { s with mem := upd s.mem b v, cardMem := upd s.cardMem b v }
  | .gpuRead _      => s
  | .copyRecord _ _ => s                                -- recording moves no bytes
  | .copyExec src dst =>
      -- F4: the card reads the CARD-VISIBLE source, and delivers those bytes.
      { s with mem := upd s.mem dst (s.cardMem src),
               cardMem := upd s.cardMem dst (s.cardMem src) }
  | .land b v       => { s with mem := upd s.mem b v }
  | .signal n       => { s with signaled := upd s.signaled n true }
  | .waitSignal _   => s                                -- byte no-op; guarded below (F3)
  | .flush bs       => { s with dirty := fun b => if b ∈ bs then false else s.dirty b }
  | .retire f       => { s with retired := upd s.retired f true }
  | .cpuLand f      => { s with landed := upd s.landed f true }
  | .sync b         => { s with cardMem := upd s.cardMem b (s.mem b) }   -- F4 coherence
  | .snapCreate src dst =>
      -- F6: the snapshot captures the host source bytes at creation.
      { s with mem := upd s.mem dst (s.mem src),
               cardMem := upd s.cardMem dst (s.mem src) }

/-- F3: a wait is ENABLED only when its signal has already been told. Every
    other event is enabled. This is the guard that makes a premature wait stuck. -/
def Enabled (s : State) : Event → Prop
  | .waitSignal n => s.signaled n = true
  | _ => True

/-- Boolean form of `Enabled`, for computation / `decide`. -/
def enabledB (s : State) : Event → Bool
  | .waitSignal n => s.signaled n
  | _ => true

theorem enabledB_iff (s : State) (e : Event) : enabledB s e = true ↔ Enabled s e := by
  cases e with
  | waitSignal n => simp [enabledB, Enabled]
  | titleWrite => simp [enabledB, Enabled]
  | titleRead => simp [enabledB, Enabled]
  | dmaWrite => simp [enabledB, Enabled]
  | gpuRead => simp [enabledB, Enabled]
  | copyRecord => simp [enabledB, Enabled]
  | copyExec => simp [enabledB, Enabled]
  | land => simp [enabledB, Enabled]
  | signal => simp [enabledB, Enabled]
  | flush => simp [enabledB, Enabled]
  | retire => simp [enabledB, Enabled]
  | cpuLand => simp [enabledB, Enabled]
  | sync => simp [enabledB, Enabled]
  | snapCreate => simp [enabledB, Enabled]

/-- F3: a guarded step. A disabled wait returns `none` (it CANNOT advance). -/
def stepGuard (s : State) (e : Event) : Option State :=
  if enabledB s e then some (step s e) else none

theorem stepGuard_wait_unsignaled (s : State) (n : Nat) (h : s.signaled n = false) :
    stepGuard s (.waitSignal n) = none := by
  simp [stepGuard, enabledB, h]

/-- Run a trace from a state (byte semantics). -/
def run : List Event → State → State
  | [], s => s
  | e :: es, s => run es (step s e)

theorem run_append (xs ys : List Event) (s : State) :
    run (xs ++ ys) s = run ys (run xs s) := by
  induction xs generalizing s with
  | nil => rfl
  | cons x xs ih =>
    simp only [List.cons_append, run]
    exact ih (step s x)

/-- Core-safe optional indexing (Lean 4.36 has no `List.get?`). -/
def nth {α : Type} : List α → Nat → Option α
  | [], _ => none
  | a :: _, 0 => some a
  | _ :: as, n + 1 => nth as n

@[simp] theorem nth_cons_zero {α : Type} (a : α) (as : List α) : nth (a :: as) 0 = some a := rfl
@[simp] theorem nth_cons_succ {α : Type} (a : α) (as : List α) (n : Nat) :
    nth (a :: as) (n + 1) = nth as n := rfl
@[simp] theorem nth_nil {α : Type} (n : Nat) : nth ([] : List α) n = none := rfl

/-- F3: a trace is a VALID execution from `s` only when every wait is enabled
    at the moment it is reached. A wait before its signal is NOT valid. -/
def validRunB : List Event → State → Bool
  | [], _ => true
  | e :: es, s => enabledB s e && validRunB es (step s e)

@[reducible] def ValidRun (es : List Event) (s : State) : Prop := validRunB es s = true

theorem validRun_cons (e : Event) (es : List Event) (s : State) :
    ValidRun (e :: es) s ↔ Enabled s e ∧ ValidRun es (step s e) := by
  simp only [ValidRun, validRunB, Bool.and_eq_true]
  rw [enabledB_iff]

/-- Which events write a given backing's HOST bytes. `sync` is a coherence op,
    not a host byte write; `snapCreate` writes the snapshot destination. -/
def IsWriteTo (b : Backing) : Event → Prop
  | .titleWrite b' _ => b' = b
  | .dmaWrite b' _   => b' = b
  | .land b' _       => b' = b
  | .copyExec _ dst  => dst = b
  | .snapCreate _ dst => dst = b
  | _ => False

/-- A done signal is a `signal` event (the relevant completion is told). -/
def IsDoneSignal : Event → Prop
  | .signal _ => True
  | _ => False

/-- A step that does not write `b` leaves `b`'s host bytes unchanged. -/
theorem step_mem_of_not_write (b : Backing) (e : Event) (s : State)
    (h : ¬ IsWriteTo b e) : (step s e).mem b = s.mem b := by
  cases e with
  | titleWrite b' v => exact upd_ne s.mem b' b v (by simpa [IsWriteTo] using h)
  | dmaWrite b' v   => exact upd_ne s.mem b' b v (by simpa [IsWriteTo] using h)
  | land b' v       => exact upd_ne s.mem b' b v (by simpa [IsWriteTo] using h)
  | copyExec src dst => exact upd_ne s.mem dst b (s.cardMem src) (by simpa [IsWriteTo] using h)
  | snapCreate src dst => exact upd_ne s.mem dst b (s.mem src) (by simpa [IsWriteTo] using h)
  | titleRead => rfl
  | gpuRead => rfl
  | copyRecord => rfl
  | signal => rfl
  | waitSignal => rfl
  | flush => rfl
  | retire => rfl
  | cpuLand => rfl
  | sync => rfl

/-- If no event of a trace writes `b`, the host bytes of `b` are preserved. -/
theorem run_preserves_mem (b : Backing) (es : List Event) (s : State)
    (h : ∀ e ∈ es, ¬ IsWriteTo b e) : (run es s).mem b = s.mem b := by
  induction es generalizing s with
  | nil => rfl
  | cons e es ih =>
    show (run es (step s e)).mem b = s.mem b
    have he : ¬ IsWriteTo b e := h e (List.mem_cons.mpr (Or.inl rfl))
    have hes : ∀ e' ∈ es, ¬ IsWriteTo b e' :=
      fun e' he' => h e' (List.mem_cons.mpr (Or.inr he'))
    rw [ih (step s e) hes]
    exact step_mem_of_not_write b e s he

/-! ## 3. PB-13: GPU DMA writes bypass the CPU dirty bit (H_Lim)

    PB-13 is the SINGLE isolated H_Lim axiom. None of the eight modelling
    defects F1..F8 establishes a hardware limitation; they are I_Lim / U_Lim. -/

/-- H_Lim (PB-13, MEASURED on the card): a GPU DMA write does not set the CPU
    PTE dirty bit, so a write-watch answer names 0 for it. This is a hardware
    fact, axiomatized, NOT an implementation choice. The model's `step` respects
    it (proved next), so the axiom is validated by the model rather than used as
    an unverified premise. -/
axiom pb13_h_lim (s : State) (b : Backing) (v : Byte) :
  (step s (.dmaWrite b v)).dirty = s.dirty

/-- The model implements PB-13: a DMA write leaves the dirty function unchanged. -/
theorem pb13_model_dma_dirty (s : State) (b : Backing) (v : Byte) :
    (step s (.dmaWrite b v)).dirty = s.dirty := rfl

/-- Consequence: a DMA write does not make a page appear in a write-watch answer.
    Landings must therefore be DECLARED and compared, not inferred from the watch
    (PB-13, LD-A16). -/
theorem pb13_dma_not_asked (s : State) (b : Backing) (v : Byte)
    (pages : List Backing) :
    pages.filter (fun x => (step s (.dmaWrite b v)).dirty x)
      = pages.filter (fun x => s.dirty x) := by
  simp [pb13_model_dma_dirty]

/-! ## 4. PB-18 legacy byte-level layer (CopyTrace)

    IMPORTANT (F1/F2): `CopyTrace` BAKES consumption-last
    (`pre ++ [copyRecord] ++ midBefore ++ boundary ++ midAfter ++ [copyExec] ++ post`),
    so EVERY CopyTrace has the card read after the boundary signal. It is kept
    for compatibility and for byte-level reference only. It is NOT the contract
    and its ordering theorem would be vacuous. The real contract lives on the
    `Ladder` (section 4L) with independently ordered positions.

    The old `legalWriteTrace` exemplar placed completion (boundary signal+wait)
    BEFORE consumption: it is itself premature completion (F2). It is retained
    as a legacy byte-level regression witness, with the defect documented; the
    genuinely legal execution is `ladderB` on the Ladder. -/

/-- A copy scenario split at the completion boundary (LEGACY, consumption-last). -/
structure CopyTrace where
  pre       : List Event
  src       : Backing
  dst       : Backing
  midBefore : List Event
  boundary  : List Event
  midAfter  : List Event
  post      : List Event

/-- The whole consumption window between the record and the card's read. -/
def mid (t : CopyTrace) : List Event := t.midBefore ++ t.boundary ++ t.midAfter

def S (t : CopyTrace) : State := run t.pre init

/-- Bytes of the source at the submit call (the record). -/
def recorded (t : CopyTrace) : Byte := (S t).mem t.src

/-- State at the completion-determined boundary. -/
def boundaryState (t : CopyTrace) : State := run (t.midBefore ++ t.boundary) (S t)

/-- Source bytes as of the completion boundary. -/
def atBoundary (t : CopyTrace) : Byte := (boundaryState t).mem t.src

/-- Host source bytes the card would read at execution (live host side). -/
def consumedSrc (t : CopyTrace) : Byte := (run t.midAfter (boundaryState t)).mem t.src

/-- Bytes delivered to the destination by the executed copy. F4: the card reads
    the CARD-VISIBLE source (`cardMem`), so this is `cardMem src` at the read. -/
def delivered (t : CopyTrace) : Byte :=
  (step (run t.midAfter (boundaryState t)) (.copyExec t.src t.dst)).mem t.dst

/-- F4: the coherence hypothesis. The card-visible source equals the host source
    at the moment of consumption. This is NOT definitional: a stale backing
    (host write not published with `sync`) violates it. -/
def CoherentSrc (t : CopyTrace) : Prop :=
  (run t.midAfter (boundaryState t)).cardMem t.src
    = (run t.midAfter (boundaryState t)).mem t.src

/-- (1) Visibility, RESTATED (F4): under the coherence hypothesis the delivered
    bytes equal the host source bytes at consumption. NOT rfl. -/
theorem pb18_visibility (t : CopyTrace) (h : CoherentSrc t) :
    delivered t = consumedSrc t := by
  simp only [delivered, consumedSrc, step, upd_same]
  exact h

/-- The boundary-byte property (F1): delivery equals the source bytes as of the
    completion boundary. This is a BYTE-EQUALITY property, NOT the contract. -/
def BoundaryBytesCorrect (t : CopyTrace) : Prop := delivered t = atBoundary t

/-- LEGACY ALIAS, NOT THE CONTRACT (F1). The old `CopyCorrect` was byte equality
    (`delivered = atBoundary`); it is kept under its old name as an alias of
    `BoundaryBytesCorrect` so existing imports survive. The real acceptance
    predicate is `ContractAccepts` on the Ladder (ordering), which byte equality
    can never substitute for. -/
def CopyCorrect (t : CopyTrace) : Prop := BoundaryBytesCorrect t

/-- No post-boundary write leaks into delivery (outcome level). -/
def PostBoundaryFrozen (t : CopyTrace) : Prop :=
  (run t.midAfter (boundaryState t)).mem t.src = (boundaryState t).mem t.src

/-- The OLD F5-defective completion-safety meaning, kept as a commented alias:
    no reuse of the source between the boundary and the read. It does NOT
    enforce ordering, so premature completion with zero writes passes it. -/
def CompletionSafeNoWrites (t : CopyTrace) : Prop :=
  ∀ e ∈ t.midAfter, ¬ IsWriteTo t.src e

/-- (3) Completion safety, FIXED (F5): the relevant completion must be CAUSED BY
    actual consumption. On the consumption-last CopyTrace this means NO done
    signal may appear before the card read (in `mid`), plus no reuse after the
    boundary. Premature completion is rejected even with zero intervening
    writes. The ordering content lives fully on the Ladder (`CompletionSafeL`). -/
def CompletionSafe (t : CopyTrace) : Prop :=
  (∀ e ∈ mid t, ¬ IsDoneSignal e) ∧ CompletionSafeNoWrites t

/-- (4) Internal correctness / snapshot intact: no write to the source anywhere
    in the consumption window. A conservative sufficient condition. -/
def WindowFrozen (t : CopyTrace) : Prop := ∀ e ∈ mid t, ¬ IsWriteTo t.src e

/-- The OLD pre-reversal reading, kept for deterministic reference tests:
    delivery equals the record-time bytes. NOT the contract. -/
def SnapshotCorrect (t : CopyTrace) : Prop := delivered t = recorded t

theorem run_copyRecord (pre : List Event) (src dst : Backing) (s : State) :
    run (pre ++ [.copyRecord src dst]) s = run pre s := by
  rw [run_append]; rfl

theorem recorded_eq (t : CopyTrace) : recorded t = (S t).mem t.src := rfl

theorem consumedSrc_eq (t : CopyTrace) :
    consumedSrc t = (run t.midAfter (boundaryState t)).mem t.src := rfl

/-- RESTATED (F4): delivered = consumedSrc under coherence. -/
theorem delivered_eq (t : CopyTrace) (h : CoherentSrc t) : delivered t = consumedSrc t :=
  pb18_visibility t h

/-- PB-18 semantic iff, RESTATED (F4): under coherence, boundary-byte correctness
    iff no post-boundary write leaks. (2) Race-free outcome. -/
theorem pb18_iff (t : CopyTrace) (h : CoherentSrc t) :
    CopyCorrect t ↔ PostBoundaryFrozen t := by
  simp only [CopyCorrect, BoundaryBytesCorrect, PostBoundaryFrozen, atBoundary]
  rw [delivered_eq t h, consumedSrc]

/-- Completion safety implies boundary-byte correctness, under coherence. -/
theorem pb18_completion_safe (t : CopyTrace) (hcoh : CoherentSrc t)
    (h : CompletionSafe t) : CopyCorrect t := by
  rw [pb18_iff t hcoh]
  exact run_preserves_mem t.src t.midAfter (boundaryState t) h.2

/-- No write in the window keeps the source bytes unchanged across the window. -/
theorem pb18_no_writes (t : CopyTrace) (h : WindowFrozen t) :
    (run (mid t) (S t)).mem t.src = (S t).mem t.src :=
  run_preserves_mem t.src (mid t) (S t) h

/-- (4) Internal correctness: an intact window implies boundary-byte correctness,
    under coherence. The conservative route. -/
theorem pb18_sound (t : CopyTrace) (hcoh : CoherentSrc t) (h : WindowFrozen t) :
    CopyCorrect t := by
  rw [pb18_iff t hcoh]
  apply run_preserves_mem t.src t.midAfter (boundaryState t)
  intro e he
  exact h e (by simp only [mid]; exact List.mem_append.mpr (Or.inr he))

/-- A frozen window also satisfies the conservative SnapshotCorrect reference,
    under coherence. -/
theorem pb18_snapshot_correct_of_frozen (t : CopyTrace) (hcoh : CoherentSrc t)
    (h : WindowFrozen t) : SnapshotCorrect t := by
  simp only [SnapshotCorrect, recorded_eq]
  rw [delivered_eq t hcoh, consumedSrc]
  have hBB : ∀ e ∈ t.midBefore ++ t.boundary, ¬ IsWriteTo t.src e := by
    intro e he
    exact h e (by simp only [mid]; exact List.mem_append.mpr (Or.inl he))
  have hAfter : ∀ e ∈ t.midAfter, ¬ IsWriteTo t.src e := by
    intro e he
    exact h e (by simp only [mid]; exact List.mem_append.mpr (Or.inr he))
  have h1 : (boundaryState t).mem t.src = (S t).mem t.src := by
    simp only [boundaryState]
    exact run_preserves_mem t.src (t.midBefore ++ t.boundary) (S t) hBB
  have h2 : (run t.midAfter (boundaryState t)).mem t.src = (boundaryState t).mem t.src :=
    run_preserves_mem t.src t.midAfter (boundaryState t) hAfter
  rw [h2, h1]

/-! ### 4a. Backings used by the traces. -/

def bSrc : Backing := ⟨0, 0, 0⟩
def bDst : Backing := ⟨1, 0, 0⟩
def bSnap : Backing := ⟨2, 0, 0⟩

theorem bSrc_ne_bSnap : bSrc ≠ bSnap := by decide
theorem bSnap_ne_bSrc : bSnap ≠ bSrc := by decide
theorem bSrc_ne_bDst : bSrc ≠ bDst := by decide
theorem bSnap_ne_bDst : bSnap ≠ bDst := by decide

/-! ### 4b. Legacy byte-level regression witness (F2 defect documented).

    `legalWriteTrace` keeps its old name and byte-level story, but its boundary
    signal+wait precede the card read: it is PREMATURE COMPLETION (F2). It is a
    counterexample to `correct = (delivered = recorded)` at the BYTE level only,
    NOT a console-legal execution. The genuinely legal execution is `ladderB`.
    A `sync` publishes the unordered write to the card side (F4 coherence). -/

def legalWriteTrace : CopyTrace where
  pre := []
  src := bSrc
  dst := bDst
  midBefore := [.titleWrite bSrc 7, .sync bSrc]  -- unordered write, then published
  boundary := [.signal 1, .waitSignal 1]         -- PREMATURE: completion before read (F2)
  midAfter := []
  post := []

theorem legalWriteTrace_coh : CoherentSrc legalWriteTrace := by
  simp [CoherentSrc, legalWriteTrace, boundaryState, S, run, step, init, upd]

theorem pb18_legal_write_correct : CopyCorrect legalWriteTrace := by
  rw [pb18_iff legalWriteTrace legalWriteTrace_coh]
  simp [PostBoundaryFrozen, legalWriteTrace, boundaryState, S, run, step, init, upd]

theorem pb18_legal_write_not_recorded : ¬ SnapshotCorrect legalWriteTrace := by
  have hd : delivered legalWriteTrace = 7 := by
    simp [delivered, legalWriteTrace, boundaryState, S, run, step, init, upd]
  have hr : recorded legalWriteTrace = 0 := by
    simp [recorded, legalWriteTrace, S, run, init]
  simp only [SnapshotCorrect, hd, hr]
  decide

/-- Legacy BYTE-LEVEL regression counterexample: violates SnapshotCorrect yet
    satisfies boundary-byte correctness. NOT a console-legal ordering (F2); see
    `ladderB` for the genuinely legal execution and `contract_not_snapshot`. -/
theorem pb18_regression_counterexample :
    ∃ t : CopyTrace, CopyCorrect t ∧ ¬ SnapshotCorrect t :=
  ⟨legalWriteTrace, pb18_legal_write_correct, pb18_legal_write_not_recorded⟩

/-! ### 4c. Completion-safety FAILs (legacy): reuse after done, before read. -/

def canaryTrace : CopyTrace where
  pre := []
  src := bSrc
  dst := bDst
  midBefore := []
  boundary := [.signal 1]
  midAfter := [.titleWrite bSrc 7, .sync bSrc]
  post := []

theorem canaryTrace_coh : CoherentSrc canaryTrace := by
  simp [CoherentSrc, canaryTrace, boundaryState, S, run, step, init, upd]

theorem pb18_canary_unsafe : ¬ CompletionSafe canaryTrace := by
  intro h
  have hs : IsDoneSignal (.signal 1) := by simp [IsDoneSignal]
  exact h.1 (.signal 1) (by simp [canaryTrace, mid]) hs

theorem pb18_canary_fail : ¬ CopyCorrect canaryTrace := by
  have hd : delivered canaryTrace = 7 := by
    simp [delivered, canaryTrace, boundaryState, S, run, step, init, upd]
  have hb : atBoundary canaryTrace = 0 := by
    simp [atBoundary, boundaryState, canaryTrace, S, run, step, init]
  simp only [CopyCorrect, BoundaryBytesCorrect, hd, hb]
  decide

def doneBeforeReadTrace : CopyTrace where
  pre := []
  src := bSrc
  dst := bDst
  midBefore := []
  boundary := [.signal 1, .waitSignal 1]
  midAfter := [.titleWrite bSrc 7, .sync bSrc]
  post := []

theorem doneBeforeReadTrace_coh : CoherentSrc doneBeforeReadTrace := by
  simp [CoherentSrc, doneBeforeReadTrace, boundaryState, S, run, step, init, upd]

theorem pb18_done_before_read_unsafe : ¬ CompletionSafe doneBeforeReadTrace := by
  intro h
  exact h.1 (.signal 1) (by simp [doneBeforeReadTrace, mid]) (by simp [IsDoneSignal])

theorem pb18_done_before_read_fail : ¬ CopyCorrect doneBeforeReadTrace := by
  have hd : delivered doneBeforeReadTrace = 7 := by
    simp [delivered, doneBeforeReadTrace, boundaryState, S, run, step, init, upd]
  have hb : atBoundary doneBeforeReadTrace = 0 := by
    simp [atBoundary, boundaryState, doneBeforeReadTrace, S, run, step, init]
  simp only [CopyCorrect, BoundaryBytesCorrect, hd, hb]
  decide

/-! ### 4d. Legacy snapshot route (F6: creation established by snapCreate). -/

/-- F6: the snapshot is CREATED from the source at submit (`snapCreate`), so it
    is not a zero-initialized separate backing. The live source is reused after
    the boundary signal, but the private snapshot is untouched. NOTE: the
    boundary signal still precedes the read here (legacy consumption-last); the
    genuinely legal snapshot flight is `ladderSnap` on the Ladder. -/
def snapshotTrace : CopyTrace where
  pre := [.titleWrite bSrc 3, .sync bSrc, .snapCreate bSrc bSnap]
  src := bSnap
  dst := bDst
  midBefore := []
  boundary := [.signal 1, .waitSignal 1]
  midAfter := [.titleWrite bSrc 7]
  post := []

theorem snapshotTrace_coh : CoherentSrc snapshotTrace := by
  simp [CoherentSrc, snapshotTrace, boundaryState, S, run, step, init, upd,
    bSnap_ne_bSrc]

/-- F6: snapshot creation copies the source bytes; the snapshot equals the
    source at creation. -/
theorem snapCreate_eq (s : State) (src dst : Backing) :
    (step s (.snapCreate src dst)).mem dst = s.mem src := by
  simp [step, upd_same]

theorem snapCreate_card_eq (s : State) (src dst : Backing) :
    (step s (.snapCreate src dst)).cardMem dst = s.mem src := by
  simp [step, upd_same]

theorem pb18_snapshot_restores : CopyCorrect snapshotTrace := by
  rw [pb18_iff snapshotTrace snapshotTrace_coh]
  apply run_preserves_mem bSnap [.titleWrite bSrc 7] (boundaryState snapshotTrace)
  intro e he
  simp only [List.mem_singleton] at he
  subst he
  simp [IsWriteTo, bSrc_ne_bSnap]

theorem pb18_snapshot_reference : SnapshotCorrect snapshotTrace := by
  have hd : delivered snapshotTrace = 3 := by
    simp [delivered, snapshotTrace, boundaryState, S, run, step, init, upd]
  have hr : recorded snapshotTrace = 3 := by
    simp [recorded, snapshotTrace, S, run, step, init, upd]
  simp only [SnapshotCorrect, hd, hr]

/-! ### 4e. Legacy consumption-order bound. -/

def orderBoundTrace : CopyTrace where
  pre := [.sync bSrc]
  src := bSrc
  dst := bDst
  midBefore := []
  boundary := []
  midAfter := []
  post := [.signal 1, .waitSignal 1, .titleWrite bSrc 7]

theorem orderBoundTrace_coh : CoherentSrc orderBoundTrace := by
  simp [CoherentSrc, orderBoundTrace, boundaryState, S, run, step, init, upd]

theorem pb18_order_bound_restores : CopyCorrect orderBoundTrace := by
  apply pb18_completion_safe orderBoundTrace orderBoundTrace_coh
  refine ⟨?_, ?_⟩
  · intro e he
    have hmid : mid orderBoundTrace = [] := by simp [mid, orderBoundTrace]
    rw [hmid] at he
    cases he
  · intro e he
    simp only [orderBoundTrace] at he
    cases he

/-- Repeating the same write keeps the value it wrote. -/
theorem run_same_write_preserves (b : Backing) (v : Byte) (es : List Event) (s : State)
    (hall : ∀ e ∈ es, e = .titleWrite b v) (hs : s.mem b = v) :
    (run es s).mem b = v := by
  induction es generalizing s with
  | nil => exact hs
  | cons e es ih =>
    have heq : e = .titleWrite b v := hall e (List.mem_cons.mpr (Or.inl rfl))
    subst heq
    show (run es (step s (.titleWrite b v))).mem b = v
    apply ih
    · intro e' he'; exact hall e' (List.mem_cons.mpr (Or.inr he'))
    · simp [step, upd_same]

/-- A nonempty window of one repeated write ends at the written value. -/
theorem run_all_same_write (b : Backing) (v : Byte) (es : List Event) (s : State)
    (hall : ∀ e ∈ es, e = .titleWrite b v) (hne : es ≠ []) :
    (run es s).mem b = v := by
  cases es with
  | nil => contradiction
  | cons e es =>
    have heq : e = .titleWrite b v := hall e (List.mem_cons.mpr (Or.inl rfl))
    subst heq
    show (run es (step s (.titleWrite b v))).mem b = v
    apply run_same_write_preserves
    · intro e' he'; exact hall e' (List.mem_cons.mpr (Or.inr he'))
    · simp [step, upd_same]

/-- Necessity of freeze for a value-changing POST-BOUNDARY write (byte level),
    under coherence. -/
theorem pb18_write_breaks (t : CopyTrace) (v : Byte) (hcoh : CoherentSrc t)
    (hw : .titleWrite t.src v ∈ t.midAfter)
    (hne : v ≠ (boundaryState t).mem t.src)
    (honly : ∀ e ∈ t.midAfter, e = .titleWrite t.src v) :
    ¬ CopyCorrect t := by
  rw [pb18_iff t hcoh]
  simp only [PostBoundaryFrozen]
  intro hf
  have hmidne : t.midAfter ≠ [] := by intro h; rw [h] at hw; cases hw
  have hval : (run t.midAfter (boundaryState t)).mem t.src = v :=
    run_all_same_write t.src v t.midAfter (boundaryState t) honly hmidne
  rw [hval] at hf
  exact hne hf

/-! ## 4L. THE EVENT LADDER (F1/F2/F5): the real contract.

    Submission, source consumption and relevant completion are INDEPENDENTLY
    ordered positions in one event list. The type imposes NO ordering, so
    illegal executions (done before consume) are expressible and the ordering
    theorem is NOT vacuous. `ContractAccepts` is the execution-ordering
    predicate; byte equality is separate and can never substitute for it.

    MEASURED corroboration (L6 input, contributor hardware test): CopyBufferRegion
    reads the source WHEN THE COMMAND EXECUTES; if the title was told complete
    before the GPU read, it may overwrite the region and the GPU reads NEW bytes
    for the EARLIER command. The ordering `tSubmit <= tConsume <= tDone` is
    exactly the property that test exercises. This is L6 evidence for the
    live-read assumption, NOT L5 (our implementation preserves it). -/

/-- An explicit event ladder. `pre` runs before submission; `events` is the
    post-submit ladder. The three positions are independent Nats: the type does
    NOT constrain their order (F2). `doneSignal` names the relevant signal. -/
structure Ladder where
  pre        : List Event
  src        : Backing
  dst        : Backing
  events     : List Event
  tSubmit    : Nat
  tConsume   : Nat
  tDone      : Nat
  doneSignal : Nat

/-- Well-formedness: the three positions name the right events. NO ordering. -/
@[reducible] def LadderWF (l : Ladder) : Prop :=
  l.tSubmit < l.events.length ∧
  nth l.events l.tSubmit = some (.copyRecord l.src l.dst) ∧
  l.tConsume < l.events.length ∧
  nth l.events l.tConsume = some (.copyExec l.src l.dst) ∧
  l.tDone < l.events.length ∧
  nth l.events l.tDone = some (.signal l.doneSignal)

/-- State just before position `i` of the ladder (after `pre`). -/
def stateAt (l : Ladder) (i : Nat) : State :=
  run (l.events.take i) (run l.pre init)

/-- Host source bytes at submission. -/
def recordedL (l : Ladder) : Byte := (stateAt l l.tSubmit).mem l.src

/-- What the card actually reads at consumption (card-visible side, F4). -/
def consumedSrcL (l : Ladder) : Byte := (stateAt l l.tConsume).cardMem l.src

/-- Host source bytes at consumption. -/
def hostSrcAtConsume (l : Ladder) : Byte := (stateAt l l.tConsume).mem l.src

/-- Bytes delivered by the executed copy: the card reads the CARD-VISIBLE source
    at the consumption position and delivers those bytes (F4). Defined via the
    copy step at `tConsume`, so it depends only on the prefix before the read. -/
def deliveredL (l : Ladder) : Byte :=
  (step (stateAt l l.tConsume) (.copyExec l.src l.dst)).mem l.dst

/-- Host source bytes when the relevant done signal is told. -/
def atDoneL (l : Ladder) : Byte := (stateAt l l.tDone).mem l.src

theorem deliveredL_eq (l : Ladder) :
    deliveredL l = (stateAt l l.tConsume).cardMem l.src := by
  simp [deliveredL, step, upd_same]

/-- (1) Visibility on the ladder: the card-visible source equals the host source
    at consumption. A REAL hypothesis (F4), discharged by coherence (`sync`). -/
def VisibilityHyp (l : Ladder) : Prop :=
  (stateAt l l.tConsume).cardMem l.src = (stateAt l l.tConsume).mem l.src

/-- Ownership / submission lifetime: the flight owns the source from submit and
    consumes within its lifetime, so submission precedes consumption. -/
def OwnershipHyp (l : Ladder) : Prop := l.tSubmit ≤ l.tConsume

/-- Lifetime: the relevant done signal is CAUSED BY the consuming fence. There
    is a retire (GPU fence edge) strictly after consumption and strictly before
    the done signal. This is the non-circular mechanism premise that yields
    consume <= done; it is NOT assumed in the type. -/
def LifetimeHyp (l : Ladder) : Prop :=
  ∃ r f, l.tConsume < r ∧ r < l.tDone ∧ nth l.events r = some (.retire f)

/-- THE ordering theorem (F2): submit <= consume <= done follows from the named
    ownership and lifetime hypotheses. Visibility is the separate byte-visibility
    family (it is not needed for the ordering itself). Non-vacuous: ladder C
    satisfies OwnershipHyp but violates LifetimeHyp, so the conclusion fails. -/
theorem ordering_from_hypotheses (l : Ladder)
    (hown : OwnershipHyp l) (hlife : LifetimeHyp l) :
    l.tSubmit ≤ l.tConsume ∧ l.tConsume ≤ l.tDone := by
  refine ⟨hown, ?_⟩
  obtain ⟨r, f, hr1, hr2, hf⟩ := hlife
  exact Nat.le_of_lt (Nat.lt_trans hr1 hr2)

/-- (3) Completion safety on the ladder (F5): consumption precedes the relevant
    done signal, so the completion is caused by actual consumption. Premature
    completion (done before consume) is rejected even with zero writes. -/
@[reducible] def CompletionSafeL (l : Ladder) : Prop := l.tConsume ≤ l.tDone

/-- THE CONTRACT (F1): an execution-ordering predicate. Well-formed, a valid
    execution (guards satisfied), and submit <= consume <= done. Byte equality
    is NOT part of it and can never substitute for it. -/
def ContractAccepts (l : Ladder) : Prop :=
  LadderWF l ∧ ValidRun (l.pre ++ l.events) init ∧
  l.tSubmit ≤ l.tConsume ∧ l.tConsume ≤ l.tDone

theorem contract_completion_safe (l : Ladder) (h : ContractAccepts l) :
    CompletionSafeL l := h.2.2.2

/-- (2) Race-free outcome on the ladder: the delivered bytes are exactly the
    card-visible source at consumption. Unordered writes before consumption MAY
    affect this value legally (the title's race); the outcome is pinned to the
    consumption epoch, not to the record. -/
def RaceFreeOutcomeL (l : Ladder) : Prop := deliveredL l = consumedSrcL l

/-- Writes at or after consumption cannot change this delivery: `deliveredL`
    depends only on the state at the consumption position (the prefix before the
    read). So a reuse after the done signal (which is after consumption when the
    contract holds) belongs to a later flight and never alters the earlier
    destination. -/
theorem deliveredL_prefix (l : Ladder) :
    deliveredL l = (run (l.events.take l.tConsume) (run l.pre init)).cardMem l.src := by
  rw [deliveredL_eq]; rfl

/-- Boundary-byte property on the ladder (SEPARATE from the contract, F1). -/
def BoundaryBytesCorrectL (l : Ladder) : Prop := deliveredL l = atDoneL l

/-- Deterministic reference on the ladder: delivered equals record-time bytes. -/
def SnapshotCorrectL (l : Ladder) : Prop := deliveredL l = recordedL l

/-! ### 4L.1 Concrete flights A / B / C and the must-fail controls.

    Every safety/correctness result has BOTH witnesses: a legal REACHABLE
    execution that satisfies it (constructible from init, guards satisfied) and
    a well-formed counterexample that violates it. The type does not rule out
    the bad execution, so the results are not vacuous (L3). -/

/-- A: clean legal execution. submit -> consume -> done -> wait. Coherent. -/
def ladderA : Ladder where
  pre := [.sync bSrc]
  src := bSrc
  dst := bDst
  events := [.copyRecord bSrc bDst, .copyExec bSrc bDst, .signal 1, .waitSignal 1]
  tSubmit := 0
  tConsume := 1
  tDone := 2
  doneSignal := 1

theorem ladderA_wf : LadderWF ladderA := by decide
theorem ladderA_valid : ValidRun (ladderA.pre ++ ladderA.events) init := by decide
theorem ladderA_accepts : ContractAccepts ladderA := by
  refine ⟨ladderA_wf, ladderA_valid, ?_, ?_⟩ <;> decide

/-- B: legal UNORDERED write between submit and consume (the title's race).
    Consumption precedes done, so it is genuinely legal; delivered (7) differs
    from recorded (0), so SnapshotCorrect fails while the contract holds. -/
def ladderB : Ladder where
  pre := [.sync bSrc]
  src := bSrc
  dst := bDst
  events := [.copyRecord bSrc bDst, .titleWrite bSrc 7, .sync bSrc,
             .copyExec bSrc bDst, .signal 1, .waitSignal 1]
  tSubmit := 0
  tConsume := 3
  tDone := 4
  doneSignal := 1

theorem ladderB_wf : LadderWF ladderB := by decide
theorem ladderB_valid : ValidRun (ladderB.pre ++ ladderB.events) init := by decide
theorem ladderB_accepts : ContractAccepts ladderB := by
  refine ⟨ladderB_wf, ladderB_valid, ?_, ?_⟩ <;> decide

theorem ladderB_delivered : deliveredL ladderB = 7 := by
  simp [deliveredL, stateAt, ladderB, run, step, init, upd]
theorem ladderB_recorded : recordedL ladderB = 0 := by
  simp [recordedL, stateAt, ladderB, run, step, init]
theorem ladderB_not_snapshot : ¬ SnapshotCorrectL ladderB := by
  simp only [SnapshotCorrectL, ladderB_delivered, ladderB_recorded]
  decide

/-- C: ILLEGAL ordering with CORRECT bytes (F1/F5). done+wait BEFORE consume,
    zero intervening writes. It is a valid execution (guards satisfied) and its
    bytes are unchanged, but consumption follows the done signal: premature
    completion. The contract REJECTS it; byte equality would wrongly accept it. -/
def ladderC : Ladder where
  pre := [.sync bSrc]
  src := bSrc
  dst := bDst
  events := [.copyRecord bSrc bDst, .signal 1, .waitSignal 1, .copyExec bSrc bDst]
  tSubmit := 0
  tConsume := 3
  tDone := 1
  doneSignal := 1

theorem ladderC_wf : LadderWF ladderC := by decide
theorem ladderC_valid : ValidRun (ladderC.pre ++ ladderC.events) init := by decide
theorem ladderC_delivered : deliveredL ladderC = 0 := by
  simp [deliveredL, stateAt, ladderC, run, step, init, upd]
theorem ladderC_recorded : recordedL ladderC = 0 := by
  simp [recordedL, stateAt, ladderC, run, step, init]
theorem ladderC_atDone : atDoneL ladderC = 0 := by
  simp [atDoneL, stateAt, ladderC, run, step, init]

/-- C has CORRECT bytes (boundary-byte and snapshot reference both hold). -/
theorem ladderC_bytes_correct : BoundaryBytesCorrectL ladderC ∧ SnapshotCorrectL ladderC := by
  refine ⟨?_, ?_⟩
  · simp only [BoundaryBytesCorrectL, ladderC_delivered, ladderC_atDone]
  · simp only [SnapshotCorrectL, ladderC_delivered, ladderC_recorded]

/-- F1/F5 MUST-FAIL: C is REJECTED by the contract despite correct bytes. -/
theorem ladderC_rejected : ¬ ContractAccepts ladderC := by
  intro h
  have hord : ladderC.tConsume ≤ ladderC.tDone := h.2.2.2
  simp [ladderC] at hord

/-- F5 MUST-FAIL: C is completion-UNSAFE even with zero intervening writes. -/
theorem ladderC_completion_unsafe : ¬ CompletionSafeL ladderC := by
  intro h
  simp [CompletionSafeL, ladderC] at h

/-- C violates LifetimeHyp (no retire between consume and done; done precedes
    consume), so the ordering theorem's hypothesis does real work. -/
theorem ladderC_no_lifetime : ¬ LifetimeHyp ladderC := by
  intro h
  obtain ⟨r, f, hr1, hr2, hf⟩ := h
  have : ladderC.tConsume < ladderC.tDone := Nat.lt_trans hr1 hr2
  simp [ladderC] at this

/-- SEPARATION direction 1 (F1): correct bytes does NOT imply contract
    acceptance. Witness C. -/
theorem bytes_correct_not_contract :
    ∃ l : Ladder, BoundaryBytesCorrectL l ∧ SnapshotCorrectL l ∧ ¬ ContractAccepts l :=
  ⟨ladderC, ladderC_bytes_correct.1, ladderC_bytes_correct.2, ladderC_rejected⟩

/-- SEPARATION direction 2: contract acceptance does NOT imply SnapshotCorrect.
    Witness B (legal unordered write). -/
theorem contract_not_snapshot :
    ∃ l : Ladder, ContractAccepts l ∧ ¬ SnapshotCorrectL l :=
  ⟨ladderB, ladderB_accepts, ladderB_not_snapshot⟩

/-! ### 4L.2 F3 must-fail: a wait before its signal is not a valid execution. -/

def waitBeforeSignal : Ladder where
  pre := []
  src := bSrc
  dst := bDst
  events := [.copyRecord bSrc bDst, .waitSignal 1, .signal 1, .copyExec bSrc bDst]
  tSubmit := 0
  tConsume := 3
  tDone := 2
  doneSignal := 1

theorem waitBeforeSignal_wf : LadderWF waitBeforeSignal := by decide

/-- F3 MUST-FAIL: waiting before the signal is NOT a valid execution. -/
theorem waitBeforeSignal_invalid : ¬ ValidRun (waitBeforeSignal.pre ++ waitBeforeSignal.events) init := by
  intro h
  have := (validRun_cons _ _ _).mp h
  have hw : Enabled init (.waitSignal 1) := by
    have h2 := (validRun_cons _ _ _).mp this.2
    exact h2.1
  simp [Enabled, init] at hw

/-- F3: the guarded step cannot advance on the unsignaled wait. -/
theorem waitBeforeSignal_stuck :
    stepGuard (run [.copyRecord bSrc bDst] init) (.waitSignal 1) = none := by
  apply stepGuard_wait_unsignaled
  simp [run, step, init]

/-- Positive control for F3: the same wait AFTER the signal is valid. -/
theorem waitAfterSignal_valid :
    ValidRun ([.copyRecord bSrc bDst, .signal 1, .waitSignal 1, .copyExec bSrc bDst]) init := by
  decide

/-! ### 4L.3 F4 must-fail: stale backing, a pre-submit write not visible. -/

/-- Stale flight: a pre-submit host write (7) is NOT published to the card side
    (no `sync`). The ordering is legal and the execution valid, but the card
    reads the stale card-visible bytes (0), so visibility FAILS. -/
def ladderStale : Ladder where
  pre := [.titleWrite bSrc 7]
  src := bSrc
  dst := bDst
  events := [.copyRecord bSrc bDst, .copyExec bSrc bDst, .signal 1, .waitSignal 1]
  tSubmit := 0
  tConsume := 1
  tDone := 2
  doneSignal := 1

theorem ladderStale_wf : LadderWF ladderStale := by decide
theorem ladderStale_valid : ValidRun (ladderStale.pre ++ ladderStale.events) init := by decide
theorem ladderStale_accepts : ContractAccepts ladderStale := by
  refine ⟨ladderStale_wf, ladderStale_valid, ?_, ?_⟩ <;> decide

theorem ladderStale_delivered : deliveredL ladderStale = 0 := by
  simp [deliveredL, stateAt, ladderStale, run, step, init, upd]
theorem ladderStale_host : hostSrcAtConsume ladderStale = 7 := by
  simp [hostSrcAtConsume, stateAt, ladderStale, run, step, init, upd]

/-- F4 MUST-FAIL: the stale flight violates the visibility hypothesis; the
    pre-submit write is NOT visible to consumption. -/
theorem ladderStale_not_visible : ¬ VisibilityHyp ladderStale := by
  intro h
  simp [VisibilityHyp, stateAt, ladderStale, run, step, init, upd] at h

/-- F4 positive control: the MEASURED coherent case (sync before submit)
    discharges visibility. -/
theorem ladderA_visible : VisibilityHyp ladderA := by
  simp [VisibilityHyp, stateAt, ladderA, run, step, init, upd]

/-- Visibility theorem on the ladder (NOT rfl): under the coherence hypothesis
    the delivered bytes equal the host source at consumption. -/
theorem ladder_visibility (l : Ladder) (hvis : VisibilityHyp l) :
    deliveredL l = hostSrcAtConsume l := by
  rw [deliveredL_eq]
  exact hvis

/-- Discharged instance: the coherent flight A satisfies visibility. -/
theorem ladderA_visibility_discharged : deliveredL ladderA = hostSrcAtConsume ladderA :=
  ladder_visibility ladderA ladderA_visible

/-- SEPARATION: ordering acceptance does NOT imply visibility (stale flight is
    accepted by ordering yet fails visibility). The four families are distinct. -/
theorem contract_not_visibility :
    ∃ l : Ladder, ContractAccepts l ∧ ¬ VisibilityHyp l :=
  ⟨ladderStale, ladderStale_accepts, ladderStale_not_visible⟩

/-! ### 4L.4 F6: snapshot creation established; uncreated backing fails. -/

/-- The snapshot flight: source written (3), published, snapshot CREATED at
    submit, then consume before done. The live source may be reused after done
    without touching the private snapshot. -/
def ladderSnap : Ladder where
  pre := [.titleWrite bSrc 3, .sync bSrc, .snapCreate bSrc bSnap]
  src := bSnap
  dst := bDst
  events := [.copyRecord bSnap bDst, .copyExec bSnap bDst, .signal 1, .waitSignal 1,
             .titleWrite bSrc 7]
  tSubmit := 0
  tConsume := 1
  tDone := 2
  doneSignal := 1

theorem ladderSnap_wf : LadderWF ladderSnap := by decide
theorem ladderSnap_valid : ValidRun (ladderSnap.pre ++ ladderSnap.events) init := by decide
theorem ladderSnap_accepts : ContractAccepts ladderSnap := by
  refine ⟨ladderSnap_wf, ladderSnap_valid, ?_, ?_⟩ <;> decide

/-- The source bytes at submit (the intended epoch the snapshot must capture). -/
def sourceAtSubmit (l : Ladder) (origSrc : Backing) : Byte :=
  (run l.pre init).mem origSrc

/-- F6 snapshot correctness: the delivered bytes equal the ORIGINAL source bytes
    at submit (the snapshot was created from the source). -/
def SnapshotCreatedCorrect (l : Ladder) (origSrc : Backing) : Prop :=
  deliveredL l = sourceAtSubmit l origSrc

theorem ladderSnap_delivered : deliveredL ladderSnap = 3 := by
  simp [deliveredL, stateAt, ladderSnap, run, step, init, upd]
theorem ladderSnap_source : sourceAtSubmit ladderSnap bSrc = 3 := by
  simp [sourceAtSubmit, ladderSnap, run, step, init, upd]

/-- F6 positive: the created snapshot delivers the source bytes. -/
theorem ladderSnap_created_correct : SnapshotCreatedCorrect ladderSnap bSrc := by
  simp only [SnapshotCreatedCorrect, ladderSnap_delivered, ladderSnap_source]

/-- F6: the snapshot equals the source AT CREATION (general). -/
theorem snapshot_equals_source_at_creation (s : State) (src dst : Backing) :
    (step s (.snapCreate src dst)).mem dst = s.mem src := snapCreate_eq s src dst

/-- The uncreated flight: NO snapCreate; the snapshot backing bSnap is
    zero-initialized. The source holds 3, but the snapshot delivers 0. -/
def ladderUncreated : Ladder where
  pre := [.titleWrite bSrc 3, .sync bSrc]
  src := bSnap
  dst := bDst
  events := [.copyRecord bSnap bDst, .copyExec bSnap bDst, .signal 1, .waitSignal 1]
  tSubmit := 0
  tConsume := 1
  tDone := 2
  doneSignal := 1

theorem ladderUncreated_wf : LadderWF ladderUncreated := by decide
theorem ladderUncreated_valid : ValidRun (ladderUncreated.pre ++ ladderUncreated.events) init := by
  decide
theorem ladderUncreated_delivered : deliveredL ladderUncreated = 0 := by
  simp [deliveredL, stateAt, ladderUncreated, run, step, init, upd,
    bSnap_ne_bSrc]
theorem ladderUncreated_source : sourceAtSubmit ladderUncreated bSrc = 3 := by
  simp [sourceAtSubmit, ladderUncreated, run, step, init, upd]

/-- F6 MUST-FAIL: an uncreated (zero-initialized) snapshot backing does NOT
    satisfy snapshot correctness. -/
theorem ladderUncreated_not_correct : ¬ SnapshotCreatedCorrect ladderUncreated bSrc := by
  simp only [SnapshotCreatedCorrect, ladderUncreated_delivered, ladderUncreated_source]
  decide

/-! ### 4L.5 F7: concrete coverage + a dischargeable prevention mechanism.

    The candidate prevention mechanism in the implementation is the strict
    `VICTORY_L0_EPOCH_CLASS` check. MEASURED/CODE input: that check is OPTIONAL,
    i.e. NOT ENFORCED by default, so book coverage alone does NOT prevent reuse.
    The mechanism hypothesis below models the check being ENFORCED; it is
    dischargeable (I_Lim: an implementation could satisfy it at a cost), never
    an axiom of impossibility. -/

/-- Concrete coverage over the ladder: every write to the source in the ladder
    has a book line (its position is booked). NOT an uninterpreted Prop (F7). -/
def BookCoverage (l : Ladder) (book : List Nat) : Prop :=
  ∀ i, i < l.events.length → IsWriteTo l.src (nth l.events i |>.getD (.titleRead l.src)) →
    i ∈ book

/-- The prevention MECHANISM (I_Lim, dischargeable): a booked write in the
    protected window (submit <= i < consume) is PREVENTED from reaching the
    source (guard / fault / admission refusal). This is the enforced strict
    check, not the optional one. -/
def PreventionMechanism (l : Ladder) (book : List Nat) : Prop :=
  ∀ i, i ∈ book → l.tSubmit ≤ i → i < l.tConsume →
    ¬ IsWriteTo l.src (nth l.events i |>.getD (.titleRead l.src))

/-- Coverage + an enforced mechanism PREVENTS writes in the window. PROVABLE
    from the two concrete hypotheses (no sorry): this is the mechanism logic. -/
theorem coverage_to_prevention (l : Ladder) (book : List Nat)
    (hlen : l.tConsume ≤ l.events.length)
    (hcov : BookCoverage l book) (hmech : PreventionMechanism l book) :
    ∀ i, l.tSubmit ≤ i → i < l.tConsume →
      ¬ IsWriteTo l.src (nth l.events i |>.getD (.titleRead l.src)) := by
  intro i hi1 hi2 hw
  have hlt : i < l.events.length := Nat.lt_of_lt_of_le hi2 hlen
  have hb : i ∈ book := hcov i hlt hw
  exact hmech i hb hi1 hi2 hw

/-- A concrete prevented flight: the source write in the window is booked and
    the mechanism is enforced, so no write reaches the source. Positive witness. -/
def ladderGuarded : Ladder where
  pre := [.sync bSrc]
  src := bSrc
  dst := bDst
  events := [.copyRecord bSrc bDst, .copyExec bSrc bDst, .signal 1, .waitSignal 1]
  tSubmit := 0
  tConsume := 1
  tDone := 2
  doneSignal := 1

theorem ladderGuarded_prevented :
    ∀ i, ladderGuarded.tSubmit ≤ i → i < ladderGuarded.tConsume →
      ¬ IsWriteTo ladderGuarded.src
        (nth ladderGuarded.events i |>.getD (.titleRead ladderGuarded.src)) := by
  intro i hi1 hi2
  simp only [ladderGuarded] at hi1 hi2
  have : i = 0 := by omega
  subst this
  simp [ladderGuarded, IsWriteTo]

/-- F7 MUST-FAIL (coverage gap): a write in the window that is NOT booked is not
    prevented by coverage alone. The book misses position 1 (a title write). -/
def ladderUnguarded : Ladder where
  pre := [.sync bSrc]
  src := bSrc
  dst := bDst
  events := [.copyRecord bSrc bDst, .titleWrite bSrc 7, .copyExec bSrc bDst,
             .signal 1, .waitSignal 1]
  tSubmit := 0
  tConsume := 2
  tDone := 3
  doneSignal := 1

/-- The empty book does NOT cover the write at position 1. -/
theorem ladderUnguarded_coverage_gap : ¬ BookCoverage ladderUnguarded [] := by
  intro h
  have hw : IsWriteTo bSrc (nth ladderUnguarded.events 1 |>.getD (.titleRead bSrc)) := by
    simp [ladderUnguarded, IsWriteTo, Option.getD]
  have hb : 1 ∈ ([] : List Nat) := h 1 (by decide) hw
  cases hb

/-- U_Lim (OPEN, NOT PROVED, PB-18 route c): establishing that the REAL ring
    book covers every write path is the empirical census gap. The conclusion is
    a CONCRETE prevention statement over the ladder (non-vacuous); it is not
    trivially provable because `realBook` is arbitrary and coverage is NOT
    given. The `sorry` marks exactly the missing empirical coverage premise.
    The optional strict check being NOT ENFORCED is why coverage alone fails. -/
theorem conjecture_pb18c_coverage_to_prevention (l : Ladder) (realBook : List Nat)
    (hmech : PreventionMechanism l realBook) :
    ∀ i, l.tSubmit ≤ i → i < l.tConsume →
      ¬ IsWriteTo l.src (nth l.events i |>.getD (.titleRead l.src)) := by
  sorry

/-! ### 4L.6 F8: concrete RelevantDone; the old existential form was vacuous. -/

/-- The title actually keys reuse of `b` on signal `n`: there is a wait on `n`
    after the done position, and every source write after done is after that
    wait (reuse is authorized by the signal). Concrete, not uninterpreted. -/
def TitleKeysReuse (l : Ladder) (b : Backing) (n : Nat) : Prop :=
  ∃ w, l.tDone < w ∧ w < l.events.length ∧
    nth l.events w = some (.waitSignal n) ∧
    ∀ i, l.tDone < i → i < l.events.length → IsWriteTo b (nth l.events i |>.getD (.titleRead b)) →
      w < i

/-- F8 concrete RelevantDone: the signal authorizes reuse of THIS source only
    if it is CAUSED BY consumption of that source (consume <= done) AND the
    title actually keys reuse on it. -/
def RelevantDone (l : Ladder) : Prop :=
  CompletionSafeL l ∧ TitleKeysReuse l l.src l.doneSignal

/-- F8 REGRESSION CANARY: the OLD existential form `∃ (authorizes : Prop),
    authorizes` is TRIVIAL (take True). This records why it was rejected: the
    sorry hid a triviality, not a real establishment gap. -/
theorem vacuity_canary : ∃ (p : Prop), p := ⟨True, trivial⟩

/-- Positive witness: ladder A has a relevant done (consume <= done, and the
    title waits on signal 1 after done; no source write after done). -/
theorem ladderA_relevant_done : RelevantDone ladderA := by
  refine ⟨?_, ?_⟩
  · decide
  · refine ⟨3, ?_, ?_, ?_, ?_⟩
    · decide
    · decide
    · decide
    · intro i hi1 hi2 hw
      have hi3 : i = 3 := by simp [ladderA] at hi1 hi2; omega
      subst hi3
      simp [ladderA, IsWriteTo, Option.getD] at hw

/-- U_Lim (OPEN, NOT PROVED, GX-A31 / PB-18 "relevant done"): WHICH signal
    (fence value or frame token) authorizes reuse of a GIVEN source during
    gameplay is NOT established. The conclusion `RelevantDone` is concrete and
    NON-vacuous (it requires consume <= done, which is not given); the `sorry`
    marks the empirical establishment gap. We do NOT invent which signal it is.
    MEASURED input: the contributor's open question is exactly which signal
    allows reuse of each region; it remains undetermined. -/
theorem conjecture_relevant_done (l : Ladder) (source : Backing) (signal : Nat)
    (hsrc : l.src = source) (hsig : l.doneSignal = signal)
    (hkeys : TitleKeysReuse l source signal) :
    RelevantDone l := by
  sorry

/-! ## 5. PB-3 / PB-11: one canonical home, fail-closed resolution -/

/-- Assigning a home refuses to create a second home for a page that already has
    one (PB-3). A contained request reuses; anything else falls back. -/
def assignHome (s : State) (b : Backing) (h : Home) : State :=
  if s.home b = none then { s with home := upd s.home b (some h) } else s

theorem assignHome_none (s : State) (b : Backing) (h : Home)
    (hb : s.home b = none) :
    assignHome s b h = { s with home := upd s.home b (some h) } := by
  simp [assignHome, hb]

theorem assignHome_some (s : State) (b : Backing) (h h' : Home)
    (hb : s.home b = some h') : assignHome s b h = s := by
  simp [assignHome, hb]

/-- PB-3: a second assignment through an alias never creates a second home; the
    first canonical home stands. -/
theorem pb3_no_second_home (s : State) (b : Backing) (h1 h2 : Home) :
    assignHome (assignHome s b h1) b h2 = assignHome s b h1 := by
  cases hb : s.home b with
  | none =>
    have hinner : (assignHome s b h1).home b = some h1 := by
      rw [assignHome_none s b h1 hb]; simp [upd_same]
    rw [assignHome_some (assignHome s b h1) b h2 h1 hinner]
  | some h' =>
    rw [assignHome_some s b h1 h' hb, assignHome_some s b h2 h' hb]

/-- The fail-closed resolver (PB-11). It only ever REUSES an existing canonical
    home; it never imports a second home. -/
inductive Resolution
  | direct (h : Home)
  | copy
  deriving DecidableEq, Repr

def resolve (s : State) (a : Addr) (want : Home) : Resolution :=
  match s.view a with
  | none => .copy
  | some b =>
    match s.home b with
    | none => .copy
    | some h => if h = want then .direct h else .copy

theorem pb11_unresolved (s : State) (a : Addr) (want : Home)
    (h : s.view a = none) : resolve s a want = .copy := by
  simp [resolve, h]

theorem pb11_nohome (s : State) (a : Addr) (want : Home) (b : Backing)
    (hv : s.view a = some b) (h : s.home b = none) : resolve s a want = .copy := by
  simp [resolve, hv, h]

theorem pb11_ambiguous (s : State) (a : Addr) (want : Home) (b : Backing) (h : Home)
    (hv : s.view a = some b) (hh : s.home b = some h) (hne : h ≠ want) :
    resolve s a want = .copy := by
  simp [resolve, hv, hh, hne]

theorem resolve_direct_aux (v : Option Backing) (hm : Backing → Option Home)
    (want h : Home)
    (hd : (match v with
      | none => Resolution.copy
      | some b => match hm b with
        | none => Resolution.copy
        | some h' => if h' = want then Resolution.direct h' else Resolution.copy)
      = Resolution.direct h) :
    ∃ b, v = some b ∧ hm b = some h ∧ h = want := by
  cases v with
  | none => simp at hd
  | some b =>
    cases hb : hm b with
    | none => simp [hb] at hd
    | some h' =>
      simp [hb] at hd
      split at hd
      · rename_i hw
        injection hd with hh
        rw [hh] at hb
        exact ⟨b, rfl, hb, hh.symm.trans hw⟩
      · cases hd

/-- PB-11: a `direct` answer always reuses an EXISTING canonical home equal to
    the request; it never produces a new or second home. -/
theorem pb11_direct_reuses (s : State) (a : Addr) (want : Home) (h : Home)
    (hd : resolve s a want = .direct h) :
    ∃ b, s.view a = some b ∧ s.home b = some h ∧ h = want :=
  resolve_direct_aux (s.view a) s.home want h (by simpa [resolve] using hd)

/-! ## 6. PB-6: a host heap span lies in ONE allocation -/

structure Alloc where
  id : Nat
  base : Nat
  size : Nat
  deriving DecidableEq, Repr

structure Span where
  alloc : Nat
  base : Nat
  len : Nat
  deriving DecidableEq, Repr

def inAlloc (sp : Span) (al : Alloc) : Prop :=
  sp.alloc = al.id ∧ al.base ≤ sp.base ∧ sp.base + sp.len ≤ al.base + al.size

def spanValid (allocs : List Alloc) (sp : Span) : Prop :=
  ∃ al ∈ allocs, inAlloc sp al

/-- PB-6 must-fail: a span crossing two private allocations is refused. -/
theorem pb6_crossing_refused :
    ¬ spanValid [⟨0, 0, 100⟩, ⟨1, 100, 100⟩] ⟨0, 50, 100⟩ := by
  intro h
  cases h with
  | intro al h =>
    cases h with
    | intro hal hin =>
      simp at hal
      cases hal with
      | inl h0 => subst h0; simp [inAlloc] at hin
      | inr h1 => subst h1; simp [inAlloc] at hin

/-- PB-6 positive control: a span inside one allocation is accepted. -/
theorem pb6_inside_ok : spanValid [⟨0, 0, 100⟩] ⟨0, 10, 20⟩ := by
  refine ⟨⟨0, 0, 100⟩, ?_, ?_⟩
  · simp
  · simp [inAlloc]

/-! ## 7. PB-7 / PB-8: home lifetime and fence authority -/

structure Flight where
  id : Nat
  epoch : Nat
  consumed : List Backing
  fence : Nat
  deriving DecidableEq, Repr

def flightDone (s : State) (f : Flight) : Prop :=
  s.retired f.id = true ∧ s.landed f.id = true

def noLiveRef (s : State) (flights : List Flight) (b : Backing) : Prop :=
  ∀ f ∈ flights, b ∈ f.consumed → flightDone s f

noncomputable def freeHome (s : State) (flights : List Flight) (b : Backing) : State := by
  classical
  exact if noLiveRef s flights b then { s with home := upd s.home b none } else s

/-- PB-7: a home is NOT freed while any live flight still references its backing. -/
theorem pb7_refused (s : State) (flights : List Flight) (b : Backing) (f : Flight)
    (hf : f ∈ flights) (href : b ∈ f.consumed) (hnot : ¬ flightDone s f) :
    freeHome s flights b = s := by
  classical
  have hnl : ¬ noLiveRef s flights b := fun h => hnot (h f hf href)
  simp [freeHome, hnl]

/-- PB-7: when no live flight references the backing, the home may be freed. -/
theorem pb7_frees (s : State) (flights : List Flight) (b : Backing)
    (h : noLiveRef s flights b) : (freeHome s flights b).home b = none := by
  classical
  simp [freeHome, h, upd_same]

/-- PB-7 must-fail: reuse after the GPU fence but before the CPU landing is
    refused (the two edges are separate). -/
theorem pb7_separate_edges (s : State) (flights : List Flight) (b : Backing) (f : Flight)
    (hf : f ∈ flights) (href : b ∈ f.consumed)
    (_hgpu : s.retired f.id = true) (hcpu : s.landed f.id = false) :
    freeHome s flights b = s := by
  apply pb7_refused s flights b f hf href
  intro hd
  have hl : s.landed f.id = true := hd.2
  rw [hcpu] at hl
  exact Bool.noConfusion hl

def retireGuard (flights : List Flight) (retired : Nat → Bool) (f : Flight) : Prop :=
  ∀ g ∈ flights, g.fence < f.fence → retired g.id = true

theorem pb8_ordered_retirement (flights : List Flight) (f : Flight)
    (retired : Nat → Bool) (hg : retireGuard flights retired f) :
    ∀ g ∈ flights, g.fence < f.fence → (upd retired f.id true) g.id = true := by
  intro g hgf hlt
  by_cases hid : g.id = f.id
  · simp [upd, hid]
  · simp only [upd, hid]; exact hg g hgf hlt

/-! ## 8. PB-22: asking coalesces per reservation, no between-flush write lost -/

structure Reservation where
  id : Nat
  pages : List Backing
  deriving DecidableEq, Repr

def ask (s : State) (r : Reservation) : List Backing :=
  r.pages.filter (fun b => s.dirty b)

/-- A non-flush step that starts with dirty `b` true keeps it true. -/
theorem step_dirty_true (b : Backing) (e : Event) (s : State)
    (htrue : s.dirty b = true) (hnf : ∀ bs, e ≠ .flush bs) :
    (step s e).dirty b = true := by
  cases e with
  | titleWrite b' v =>
    simp only [step, upd]
    split
    · rfl
    · exact htrue
  | flush bs => exfalso; exact hnf bs rfl
  | titleRead => exact htrue
  | dmaWrite => exact htrue
  | gpuRead => exact htrue
  | copyRecord => exact htrue
  | copyExec => exact htrue
  | land => exact htrue
  | signal => exact htrue
  | waitSignal => exact htrue
  | retire => exact htrue
  | cpuLand => exact htrue
  | sync => exact htrue
  | snapCreate => exact htrue

/-- With no flush in the trace, a true dirty bit stays true. -/
theorem dirty_stays_true (b : Backing) (es : List Event) (s : State)
    (htrue : s.dirty b = true) (hnf : ∀ e ∈ es, ∀ bs, e ≠ .flush bs) :
    (run es s).dirty b = true := by
  induction es generalizing s with
  | nil => exact htrue
  | cons e es ih =>
    show (run es (step s e)).dirty b = true
    apply ih
    · exact step_dirty_true b e s htrue
        (fun bs => hnf e (List.mem_cons.mpr (Or.inl rfl)) bs)
    · intro e' he' bs; exact hnf e' (List.mem_cons.mpr (Or.inr he')) bs

/-- A title write to `b` in a flush-free trace sets `b`'s dirty bit. -/
theorem write_sets_dirty (b : Backing) (es : List Event) (s : State) (v : Byte)
    (hw : .titleWrite b v ∈ es) (hnf : ∀ e ∈ es, ∀ bs, e ≠ .flush bs) :
    (run es s).dirty b = true := by
  induction es generalizing s with
  | nil => cases hw
  | cons e es ih =>
    simp only [List.mem_cons] at hw
    cases hw with
    | inl heq =>
      subst heq
      show (run es (step s (.titleWrite b v))).dirty b = true
      apply dirty_stays_true
      · simp [step, upd_same]
      · intro e' he' bs; exact hnf e' (List.mem_cons.mpr (Or.inr he')) bs
    | inr hmem =>
      show (run es (step s e)).dirty b = true
      apply ih
      · exact hmem
      · intro e' he' bs; exact hnf e' (List.mem_cons.mpr (Or.inr he')) bs

/-- PB-22: a between-flush write is found by the asking (no lost write). -/
theorem pb22_no_lost_write (r : Reservation) (b : Backing) (hb : b ∈ r.pages)
    (es : List Event) (s : State) (v : Byte)
    (hw : .titleWrite b v ∈ es) (hnf : ∀ e ∈ es, ∀ bs, e ≠ .flush bs) :
    b ∈ ask (run es s) r := by
  simp only [ask, List.mem_filter]
  exact ⟨hb, write_sets_dirty b es s v hw hnf⟩

end ZeroCopy
