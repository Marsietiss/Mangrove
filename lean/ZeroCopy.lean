/-
  ZeroCopy.lean

  A Lean 4 formalization of the zero-copy title-memory model and its contract
  set (rule ids PB-1..22, with the platform axiom ids MEM / WT / CP / GX / LD).
  Neutral names only: "title" = the guest program, "card" = the GPU, "host" =
  the translation layer. No platform text is reproduced; rule ids are our own
  contract ids.

  Status legend (see LEAN-FORMALIZATION-1.md):
    PROVED    = a theorem with a checked proof.
    AXIOM     = a hardware limit, labelled H_Lim (assumed, not derived).
    CONJECTURE= an implementation / understanding limit, labelled I_Lim / U_Lim,
                explicitly marked `sorry`, OPEN, never claimed proved.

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

/-! ## 2. State, events, and the step semantics -/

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
  mem      : Backing → Byte
  dirty    : Backing → Bool          -- CPU write-watch dirty bit per page
  home     : Backing → Option Home   -- canonical home per live page
  view     : View                    -- address -> backing
  signaled : Nat → Bool              -- completion signals told to the title
  retired  : Nat → Bool              -- GPU fence edge of a flight
  landed   : Nat → Bool              -- CPU landing edge of a flight (PB-7)

def init : State where
  mem      := fun _ => 0
  dirty    := fun _ => false
  home     := fun _ => none
  view     := fun _ => none
  signaled := fun _ => false
  retired  := fun _ => false
  landed   := fun _ => false

/-- The events of the model. A queued copy is split into its record (at the
    submit call) and its execution (the card reading LIVE memory), which is the
    heart of PB-18. -/
inductive Event
  | titleWrite (b : Backing) (v : Byte)   -- CPU store through a view
  | titleRead  (b : Backing)
  | dmaWrite   (b : Backing) (v : Byte)   -- GPU DMA write, bypasses CPU dirty bit
  | gpuRead    (b : Backing)              -- GPU read-at-execution (live)
  | copyRecord (src dst : Backing)        -- queued CopyBufferRegion recorded
  | copyExec   (src dst : Backing)        -- the card performs the copy: reads live src
  | land       (b : Backing) (v : Byte)   -- a declared landing writes host bytes
  | signal     (n : Nat)                  -- a completion signal is told
  | waitSignal (n : Nat)                  -- the title waits for a completion signal
  | flush      (bs : List Backing)        -- write-watch flush: clears dirty bits
  | retire     (f : Nat)                  -- GPU fence edge of flight f
  | cpuLand    (f : Nat)                  -- CPU landing edge of flight f

def step (s : State) : Event → State
  | .titleWrite b v => { s with mem := upd s.mem b v, dirty := upd s.dirty b true }
  | .titleRead _    => s
  | .dmaWrite b v   => { s with mem := upd s.mem b v }   -- dirty NOT touched (PB-13)
  | .gpuRead _      => s
  | .copyRecord _ _ => s                                -- recording moves no bytes
  | .copyExec src dst => { s with mem := upd s.mem dst (s.mem src) }  -- reads LIVE src
  | .land b v       => { s with mem := upd s.mem b v }
  | .signal n       => { s with signaled := upd s.signaled n true }
  | .waitSignal _   => s
  | .flush bs       => { s with dirty := fun b => if b ∈ bs then false else s.dirty b }
  | .retire f       => { s with retired := upd s.retired f true }
  | .cpuLand f      => { s with landed := upd s.landed f true }

/-- Run a trace from a state. -/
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

/-- Which events write a given backing. -/
def IsWriteTo (b : Backing) : Event → Prop
  | .titleWrite b' _ => b' = b
  | .dmaWrite b' _   => b' = b
  | .land b' _       => b' = b
  | .copyExec _ dst  => dst = b
  | _ => False

/-- A step that does not write `b` leaves `b`'s bytes unchanged. -/
theorem step_mem_of_not_write (b : Backing) (e : Event) (s : State)
    (h : ¬ IsWriteTo b e) : (step s e).mem b = s.mem b := by
  cases e with
  | titleWrite b' v => exact upd_ne s.mem b' b v (by simpa [IsWriteTo] using h)
  | dmaWrite b' v   => exact upd_ne s.mem b' b v (by simpa [IsWriteTo] using h)
  | land b' v       => exact upd_ne s.mem b' b v (by simpa [IsWriteTo] using h)
  | copyExec src dst => exact upd_ne s.mem dst b (s.mem src) (by simpa [IsWriteTo] using h)
  | titleRead => rfl
  | gpuRead => rfl
  | copyRecord => rfl
  | signal => rfl
  | waitSignal => rfl
  | flush => rfl
  | retire => rfl
  | cpuLand => rfl

/-- If no event of a trace writes `b`, the bytes of `b` are preserved. -/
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

/-! ## 3. PB-13: GPU DMA writes bypass the CPU dirty bit (H_Lim) -/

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

/-! ## 4. PB-18 (revised, consumption-epoch semantics)

    The console contract distinguishes FOUR properties, not the single
    over-strict "delivered = recorded" of the pre-reversal reading:
      (1) Visibility         : pre-submit writes are visible to the consuming
                               operation (the card reads LIVE memory).
      (2) Race-free outcome  : UNORDERED post-submission writes before the
                               relevant completion MAY affect the delivered value.
      (3) Completion safety  : source consumption must finish before the title is
                               authorized to reuse that source (no reuse after the
                               done signal but before the card read).
      (4) Internal correctness: a private snapshot stays intact until consumption
                               finishes.
    Correctness is relative to the completion-determined consumption boundary.
    The old `delivered = recorded` is kept as `SnapshotCorrect`, a conservative
    deterministic-reference condition, NOT the contract. Explicit synchronization
    (the boundary signal + wait) imposes the additional requirement that after it
    the source is not reused before the card actually reads. -/

/-- A copy scenario split at the completion boundary. The full trace is
    `pre ++ [copyRecord] ++ midBefore ++ boundary ++ midAfter ++ [copyExec] ++ post`.
    `midBefore` holds UNORDERED post-submission events BEFORE the relevant
    completion; `boundary` holds the completion signal (and the title's wait) that
    authorizes reuse relative to consumption; `midAfter` holds events AFTER the
    completion but BEFORE the card's actual read. -/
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

/-- State at the completion-determined boundary: after the unordered pre-completion
    events and the completion signal, before any post-boundary event. -/
def boundaryState (t : CopyTrace) : State := run (t.midBefore ++ t.boundary) (S t)

/-- Source bytes as of the completion boundary: the value the copy must deliver. -/
def atBoundary (t : CopyTrace) : Byte := (boundaryState t).mem t.src

/-- Bytes of the source the card actually reads at execution (live). -/
def consumedSrc (t : CopyTrace) : Byte := (run t.midAfter (boundaryState t)).mem t.src

/-- Bytes delivered to the destination by the executed copy (reads LIVE src). -/
def delivered (t : CopyTrace) : Byte :=
  (step (run t.midAfter (boundaryState t)) (.copyExec t.src t.dst)).mem t.dst

/-- (1) Visibility: the card reads LIVE memory at execution, so every write that
    landed before consumption (including all pre-submit writes) is visible to the
    consuming operation. A recorded copy is NOT a record-time snapshot. -/
theorem pb18_visibility (t : CopyTrace) : delivered t = consumedSrc t := by
  simp only [delivered, consumedSrc, step, upd_same]

/-- The revised contract: delivery must equal the source bytes as of the
    completion boundary. Unordered pre-completion writes are reflected on both
    sides and are CORRECT; only a post-boundary write that leaks breaks it. This
    is NOT `delivered = recorded`. -/
def CopyCorrect (t : CopyTrace) : Prop := delivered t = atBoundary t

/-- No post-boundary write leaks into delivery (outcome level). -/
def PostBoundaryFrozen (t : CopyTrace) : Prop :=
  (run t.midAfter (boundaryState t)).mem t.src = (boundaryState t).mem t.src

/-- (3) Completion safety: no reuse of the source between the relevant completion
    signal and the card's actual read. This is the enforceable safety rule. -/
def CompletionSafe (t : CopyTrace) : Prop := ∀ e ∈ t.midAfter, ¬ IsWriteTo t.src e

/-- (4) Internal correctness / snapshot intact: no write to the source anywhere in
    the consumption window. A conservative sufficient condition. -/
def WindowFrozen (t : CopyTrace) : Prop := ∀ e ∈ mid t, ¬ IsWriteTo t.src e

/-- The OLD pre-reversal reading, kept under a new name for deterministic
    reference tests: delivery equals the record-time bytes. NOT the contract. -/
def SnapshotCorrect (t : CopyTrace) : Prop := delivered t = recorded t

theorem run_copyRecord (pre : List Event) (src dst : Backing) (s : State) :
    run (pre ++ [.copyRecord src dst]) s = run pre s := by
  rw [run_append]; rfl

theorem recorded_eq (t : CopyTrace) : recorded t = (S t).mem t.src := rfl

theorem consumedSrc_eq (t : CopyTrace) :
    consumedSrc t = (run t.midAfter (boundaryState t)).mem t.src := rfl

theorem delivered_eq (t : CopyTrace) : delivered t = consumedSrc t :=
  pb18_visibility t

/-- PB-18 semantic iff: correct iff no post-boundary write leaks into delivery.
    (2) Race-free outcome: correctness does NOT depend on the unordered
    pre-completion writes in `midBefore`; only post-boundary leakage matters. -/
theorem pb18_iff (t : CopyTrace) : CopyCorrect t ↔ PostBoundaryFrozen t := by
  simp only [CopyCorrect, PostBoundaryFrozen, delivered_eq, consumedSrc, atBoundary]

/-- Completion safety implies correctness (the enforceable route). -/
theorem pb18_completion_safe (t : CopyTrace) (h : CompletionSafe t) : CopyCorrect t := by
  rw [pb18_iff]
  exact run_preserves_mem t.src t.midAfter (boundaryState t) h

/-- No write in the window keeps the source bytes unchanged across the window. -/
theorem pb18_no_writes (t : CopyTrace) (h : WindowFrozen t) :
    (run (mid t) (S t)).mem t.src = (S t).mem t.src :=
  run_preserves_mem t.src (mid t) (S t) h

/-- (4) Internal correctness: an intact window (e.g. a private snapshot never
    written) implies correctness. The conservative route. -/
theorem pb18_sound (t : CopyTrace) (h : WindowFrozen t) : CopyCorrect t := by
  apply pb18_completion_safe
  intro e he
  exact h e (by simp only [mid]; exact List.mem_append.mpr (Or.inr he))

/-- A frozen window also satisfies the conservative SnapshotCorrect reference. -/
theorem pb18_snapshot_correct_of_frozen (t : CopyTrace) (h : WindowFrozen t) :
    SnapshotCorrect t := by
  simp only [SnapshotCorrect, delivered_eq, consumedSrc, recorded_eq]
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

/-! ### 4b. THE regression counterexample: violates SnapshotCorrect, satisfies the
    console contract. An UNORDERED post-submission write before the relevant
    completion changes the delivered bytes; no post-boundary reuse leaks. This is
    a mathematical counterexample to the original over-restrictive PB-18. -/

/-- A legal unordered post-submission write BEFORE the completion boundary. It
    changes the delivered bytes vs the recorded bytes, yet the copy is CORRECT:
    the write is reflected at the boundary and no post-boundary write leaks. -/
def legalWriteTrace : CopyTrace where
  pre := []
  src := bSrc
  dst := bDst
  midBefore := [.titleWrite bSrc 7]       -- unordered write before completion
  boundary := [.signal 1, .waitSignal 1]  -- the relevant completion / synchronization
  midAfter := []                          -- no reuse after completion before read
  post := []

theorem pb18_legal_write_correct : CopyCorrect legalWriteTrace := by
  rw [pb18_iff]
  simp only [PostBoundaryFrozen, legalWriteTrace, run]

theorem pb18_legal_write_not_recorded : ¬ SnapshotCorrect legalWriteTrace := by
  have hd : delivered legalWriteTrace = 7 := by
    simp [delivered, legalWriteTrace, bSrc, boundaryState, S, run, step, init, upd]
  have hr : recorded legalWriteTrace = 0 := by
    simp [recorded, legalWriteTrace, bSrc, S, run, init]
  simp only [SnapshotCorrect, hd, hr]
  decide

/-- The MOST IMPORTANT regression theorem: an execution that violates the old
    over-strict PB-18 (SnapshotCorrect) yet satisfies the console contract
    (CopyCorrect). A mathematical counterexample to `correct = (delivered =
    recorded)`. -/
theorem pb18_regression_counterexample :
    ∃ t : CopyTrace, CopyCorrect t ∧ ¬ SnapshotCorrect t :=
  ⟨legalWriteTrace, pb18_legal_write_correct, pb18_legal_write_not_recorded⟩

/-! ### 4c. Completion-safety FAILs: reuse after the done signal, before the read. -/

/-- The measured card-canary FAIL, re-read under the consumption-epoch semantics:
    a completion signal is TOLD (the title keys reuse on it) BEFORE the card
    actually consumes; the title reuses the source, the card then reads live
    bytes. The reuse is ordered AFTER the boundary but BEFORE the read, so it
    leaks into delivery: a completion-safety violation, INCORRECT. (A queued copy
    over live source is not a snapshot.) -/
def canaryTrace : CopyTrace where
  pre := []
  src := bSrc
  dst := bDst
  midBefore := []
  boundary := [.signal 1]               -- completion TOLD before the card reads
  midAfter := [.titleWrite bSrc 7]      -- reuse after done, before read
  post := []

theorem pb18_canary_unsafe : ¬ CompletionSafe canaryTrace := by
  intro h
  exact h (.titleWrite bSrc 7) (by simp [canaryTrace]) (by simp [IsWriteTo, canaryTrace])

theorem pb18_canary_fail : ¬ CopyCorrect canaryTrace := by
  have hd : delivered canaryTrace = 7 := by
    simp [delivered, canaryTrace, bSrc, boundaryState, S, run, step, init, upd]
  have hb : atBoundary canaryTrace = 0 := by
    simp [atBoundary, boundaryState, canaryTrace, bSrc, S, run, step, init]
  simp only [CopyCorrect, hd, hb]
  decide

/-- The revised hazard made explicit: the completion signal is TOLD and the title
    WAITS on it (authorizing reuse) BEFORE the card consumes; the title reuses the
    source, the card then reads live bytes. A completion-safety violation,
    INCORRECT ("source read after the relevant done / reuse after done before
    read"). -/
def doneBeforeReadTrace : CopyTrace where
  pre := []
  src := bSrc
  dst := bDst
  midBefore := []
  boundary := [.signal 1, .waitSignal 1]  -- told AND waited before the card reads
  midAfter := [.titleWrite bSrc 7]
  post := []

theorem pb18_done_before_read_unsafe : ¬ CompletionSafe doneBeforeReadTrace := by
  intro h
  exact h (.titleWrite bSrc 7) (by simp [doneBeforeReadTrace]) (by simp [IsWriteTo, doneBeforeReadTrace])

theorem pb18_done_before_read_fail : ¬ CopyCorrect doneBeforeReadTrace := by
  have hd : delivered doneBeforeReadTrace = 7 := by
    simp [delivered, doneBeforeReadTrace, bSrc, boundaryState, S, run, step, init, upd]
  have hb : atBoundary doneBeforeReadTrace = 0 := by
    simp [atBoundary, boundaryState, doneBeforeReadTrace, bSrc, S, run, step, init]
  simp only [CopyCorrect, hd, hb]
  decide

/-! ### 4d. Internal correctness: the snapshot route restores correctness. -/

/-- An epoch-frozen private snapshot: the copy reads a snapshot backing that is
    never written, even though the LIVE source is reused after the completion
    signal. The snapshot stays intact until consumption finishes. -/
def snapshotTrace : CopyTrace where
  pre := []
  src := bSnap
  dst := bDst
  midBefore := []
  boundary := [.signal 1, .waitSignal 1]
  midAfter := [.titleWrite bSrc 7]   -- live source reused; the snapshot is untouched
  post := []

theorem pb18_snapshot_restores : CopyCorrect snapshotTrace := by
  apply pb18_completion_safe
  intro e he
  simp only [snapshotTrace, List.mem_singleton] at he
  subst he
  simp [IsWriteTo, bSrc, bSnap, snapshotTrace]

/-- The intact snapshot also satisfies the deterministic SnapshotCorrect
    reference (its bytes never change, so delivered = recorded). -/
theorem pb18_snapshot_reference : SnapshotCorrect snapshotTrace := by
  have hd : delivered snapshotTrace = 0 := by
    simp [delivered, snapshotTrace, bSnap, bSrc, boundaryState, S, run, step, init, upd]
  have hr : recorded snapshotTrace = 0 := by
    simp [recorded, snapshotTrace, bSnap, S, run, init]
  simp only [SnapshotCorrect, hd, hr]

/-! ### 4e. The consumption-order bound restores correctness. -/

/-- The reuse is ordered AFTER consumption (and after the done signal the title
    waits on), in `post`. The window is empty, so the source is frozen to the
    card's read; the later write belongs to a later flight. -/
def orderBoundTrace : CopyTrace where
  pre := []
  src := bSrc
  dst := bDst
  midBefore := []
  boundary := []
  midAfter := []
  post := [.signal 1, .waitSignal 1, .titleWrite bSrc 7]

theorem pb18_order_bound_restores : CopyCorrect orderBoundTrace := by
  apply pb18_completion_safe
  intro e he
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

/-- Necessity of freeze for a value-changing POST-BOUNDARY write: if `midAfter`
    (after the completion, before the read) writes a different value to the
    source, the copy is incorrect. A same-value write is the only outcome-level
    exception; completion safety conservatively forbids any reuse after the done
    signal because the layer cannot assume a write preserves the value. -/
theorem pb18_write_breaks (t : CopyTrace) (v : Byte)
    (hw : .titleWrite t.src v ∈ t.midAfter)
    (hne : v ≠ (boundaryState t).mem t.src)
    (honly : ∀ e ∈ t.midAfter, e = .titleWrite t.src v) :
    ¬ CopyCorrect t := by
  rw [pb18_iff]
  simp only [PostBoundaryFrozen]
  intro hf
  have hmidne : t.midAfter ≠ [] := by intro h; rw [h] at hw; cases hw
  have hval : (run t.midAfter (boundaryState t)).mem t.src = v :=
    run_all_same_write t.src v t.midAfter (boundaryState t) honly hmidne
  rw [hval] at hf
  exact hne hf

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
    home; it never imports a second home. Unresolved, homeless, or ambiguous
    (aliased to a different home) requests fall back to the copy path. -/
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

/-- Auxiliary: the resolver's match, on explicit option values. -/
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

/-- PB-11: a `direct` answer always reuses an EXISTING canonical home equal to the
    request; it never produces a new or second home. -/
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

/-- A flight is done only when BOTH edges retired: the GPU fence and the CPU
    landing (PB-7: they are separate edges). -/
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

/-- PB-8: fence authority = queue order + ordered retirement. Retiring a flight
    only when every earlier-fence flight is retired keeps the retired set
    downward-closed in fence order (no numeric per-backing fence is needed). -/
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

/-- An asking returns the dirty pages of a reservation (one walk per flush). -/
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

/-- PB-22: a between-flush write is found by the asking (no lost write). Because
    the answer depends only on the accumulated dirty state, coalescing many asks
    per reservation between flushes loses nothing: every write since the last
    flush is named by the next ask. -/
theorem pb22_no_lost_write (r : Reservation) (b : Backing) (hb : b ∈ r.pages)
    (es : List Event) (s : State) (v : Byte)
    (hw : .titleWrite b v ∈ es) (hnf : ∀ e ∈ es, ∀ bs, e ≠ .flush bs) :
    b ∈ ask (run es s) r := by
  simp only [ask, List.mem_filter]
  exact ⟨hb, write_sets_dirty b es s v hw hnf⟩

/-! ## 9. Open routes: conjectures (I_Lim / U_Lim), NOT proved impossibilities -/

/-- U_Lim (OPEN, NOT PROVED, PB-18 route c): the ring-book admission step. The
    implication "prevention => frozen" IS proved (`pb18_no_writes`). What is open
    is deriving the prevention premise from a ring book whose COVERAGE of every
    take / write / give-back / release / read path is established. Coverage is an
    empirical property of the real system, not admitted in our build (the one live
    run logged no book line). We state the open step as a conjecture; the `sorry`
    marks exactly the empirical gap, never a claimed proof. -/
theorem conjecture_pb18c_coverage_to_prevention (t : CopyTrace)
    (Coverage : Prop) (hcov : Coverage) :
    ∀ e ∈ mid t, ¬ IsWriteTo t.src e := by
  sorry

/-- U_Lim (OPEN, NOT PROVED, GX-A31 / PB-18 "relevant done"): which completion
    signal (fence value or frame token) authorizes reuse of a GIVEN source is not
    established. A signal counts only for memory whose reuse the title actually
    keys on it. We state the open establishment as a conjecture. -/
theorem conjecture_relevant_done (source : Backing) (signal : Nat)
    (Keys : Backing → Nat → Prop) (hkeys : Keys source signal) :
    ∃ (authorizes : Prop), authorizes := by
  sorry

end ZeroCopy