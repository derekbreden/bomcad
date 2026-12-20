import Std
import Lean.Data.Json

/- Discrete shop-floor operation flow and overlapped APS transfer-batch bounds.
   Quantities are nonnegative integers (scaled whole units). Each routing
   operation tracks confirmed good, confirmed scrap, downstream released units,
   minimum send-ahead batch size, and whether its inspection hold is open. -/
namespace ShopFloor

structure OpSlot where
  seq : Nat
  minSendAhead : Nat
  good : Nat := 0
  scrap : Nat := 0
  released : Nat := 0
  gateOpen : Bool := true
  deriving DecidableEq, Repr, Lean.ToJson

structure Order where
  planned : Nat
  remake : Nat := 0
  ops : List OpSlot
  deriving DecidableEq, Repr

def Order.lotSupply (o : Order) : Nat := o.planned + o.remake

def inputAvailAt (supply : Nat) : List OpSlot → Nat → Nat
  | [], _ => 0
  | _ :: _, 0 => supply
  | s :: rest, idx + 1 => inputAvailAt s.released rest idx

def ValidSlot (avail : Nat) (s : OpSlot) : Prop :=
  s.good + s.scrap ≤ avail ∧ s.released ≤ s.good

def ValidChain (supply : Nat) : List OpSlot → Prop
  | [] => True
  | s :: rest => ValidSlot supply s ∧ ValidChain s.released rest

def Order.valid (o : Order) : Prop :=
  ValidChain o.lotSupply o.ops

def finishedOutput (supply : Nat) : List OpSlot → Nat
  | [] => supply
  | s :: rest => finishedOutput s.released rest

def totalScrap : List OpSlot → Nat
  | [] => 0
  | s :: rest => s.scrap + totalScrap rest

def inProcess (supply : Nat) : List OpSlot → Nat
  | [] => 0
  | s :: rest => (supply - (s.good + s.scrap)) + inProcess s.released rest

def awaitingTransfer : List OpSlot → Nat
  | [] => 0
  | s :: rest => (s.good - s.released) + awaitingTransfer rest

theorem validChain_getElem {supply : Nat} {ops : List OpSlot}
    (hv : ValidChain supply ops) (i : Nat) (hi : i < ops.length) :
    ValidSlot (inputAvailAt supply ops i) ops[i] := by
  induction ops generalizing supply i with
  | nil => simp at hi
  | cons s rest ih =>
    cases i with
    | zero =>
      exact hv.1
    | succ k =>
      exact ih hv.2 k (by simpa using hi)

/- Invariant 3 (core): exact unit conservation across any valid routing chain
   of arbitrary length. -/
theorem chain_conservation (supply : Nat) (ops : List OpSlot) (hv : ValidChain supply ops) :
    finishedOutput supply ops + totalScrap ops + inProcess supply ops + awaitingTransfer ops =
      supply := by
  induction ops generalizing supply with
  | nil =>
    simp [finishedOutput, totalScrap, inProcess, awaitingTransfer]
  | cons s rest ih =>
    obtain ⟨⟨hbound, hrel⟩, hrest⟩ := hv
    have hsub := ih s.released hrest
    simp only [finishedOutput, totalScrap, inProcess, awaitingTransfer]
    omega

theorem validChain_monotone_supply {supply1 supply2 : Nat} {ops : List OpSlot}
    (hle : supply1 ≤ supply2) (hv : ValidChain supply1 ops) :
    ValidChain supply2 ops := by
  cases ops with
  | nil => trivial
  | cons s rest =>
    obtain ⟨⟨hbound, hrel⟩, hrest⟩ := hv
    exact ⟨⟨by omega, hrel⟩, hrest⟩

def isFinalFlush (avail : Nat) (s : OpSlot) (qty : Nat) : Bool :=
  let releasable := s.good - s.released
  let remainingUnconfirmed := avail - (s.good + s.scrap)
  qty == releasable && (remainingUnconfirmed == 0 || releasable + remainingUnconfirmed < s.minSendAhead)

def canTransfer (avail : Nat) (s : OpSlot) (qty : Nat) : Bool :=
  qty > 0 &&
  s.gateOpen &&
  s.released ≤ s.good &&
  qty ≤ s.good - s.released &&
  (s.minSendAhead == 0 || qty ≥ s.minSendAhead || isFinalFlush avail s qty)

def confirmAt (supply : Nat) : List OpSlot → Nat → Nat → Nat → Bool → Option (List OpSlot)
  | [], _, _, _, _ => none
  | s :: rest, 0, good, scrap, autoRel =>
    if s.good + s.scrap + good + scrap ≤ supply ∧ s.released ≤ s.good then
      let nextGood := s.good + good
      let nextScrap := s.scrap + scrap
      let nextRel := if autoRel && s.gateOpen then s.released + good else s.released
      some ({ s with good := nextGood, scrap := nextScrap, released := nextRel } :: rest)
    else none
  | s :: rest, idx + 1, good, scrap, autoRel =>
    (confirmAt s.released rest idx good scrap autoRel).map (s :: ·)

def transferAt (supply : Nat) : List OpSlot → Nat → Nat → Option (List OpSlot)
  | [], _, _ => none
  | s :: rest, 0, qty =>
    if canTransfer supply s qty then
      some ({ s with released := s.released + qty } :: rest)
    else none
  | s :: rest, idx + 1, qty =>
    (transferAt s.released rest idx qty).map (s :: ·)

def setHoldAt : List OpSlot → Nat → Bool → Option (List OpSlot)
  | [], _, _ => none
  | s :: rest, 0, openFlag => some ({ s with gateOpen := openFlag } :: rest)
  | s :: rest, idx + 1, openFlag => (setHoldAt rest idx openFlag).map (s :: ·)

inductive ShopAction
  | confirm (idx good scrap : Nat) (autoRelease : Bool)
  | setHold (idx : Nat) (openFlag : Bool)
  | transfer (idx qty : Nat)
  | remake (qty : Nat)
  | scrapAndRemake (idx qty : Nat)
  deriving DecidableEq, Repr, Lean.ToJson

def applyAction (o : Order) : ShopAction → Option Order
  | .confirm idx good scrap autoRel =>
    (confirmAt o.lotSupply o.ops idx good scrap autoRel).map fun ops => { o with ops }
  | .setHold idx openFlag =>
    (setHoldAt o.ops idx openFlag).map fun ops => { o with ops }
  | .transfer idx qty =>
    (transferAt o.lotSupply o.ops idx qty).map fun ops => { o with ops }
  | .remake qty =>
    if qty > 0 then some { o with remake := o.remake + qty } else none
  | .scrapAndRemake idx qty =>
    if qty > 0 then
      (confirmAt o.lotSupply o.ops idx 0 qty false).map fun ops =>
        { o with remake := o.remake + qty, ops }
    else none

def step (o : Order) (act : ShopAction) : Order :=
  (applyAction o act).getD o

theorem confirmAt_preserves {supply : Nat} {ops ops' : List OpSlot}
    {idx good scrap : Nat} {autoRel : Bool}
    (hv : ValidChain supply ops)
    (heq : confirmAt supply ops idx good scrap autoRel = some ops') :
    ValidChain supply ops' := by
  induction ops generalizing supply idx ops' with
  | nil => simp [confirmAt] at heq
  | cons s rest ih =>
    obtain ⟨⟨hbound, hrel⟩, hrest⟩ := hv
    cases idx with
    | zero =>
      simp only [confirmAt] at heq
      split at heq
      · rename_i hok
        cases heq
        refine ⟨⟨by dsimp; omega, ?_⟩, ?_⟩
        · cases autoRel <;> cases s.gateOpen <;> simp <;> omega
        · apply validChain_monotone_supply _ hrest
          cases autoRel <;> cases s.gateOpen <;> simp <;> omega
      · cases heq
    | succ k =>
      simp only [confirmAt, Option.map_eq_some_iff] at heq
      obtain ⟨rest', hsub, rfl⟩ := heq
      exact ⟨⟨hbound, hrel⟩, ih hrest hsub⟩

theorem transferAt_preserves {supply : Nat} {ops ops' : List OpSlot}
    {idx qty : Nat}
    (hv : ValidChain supply ops)
    (heq : transferAt supply ops idx qty = some ops') :
    ValidChain supply ops' := by
  induction ops generalizing supply idx ops' with
  | nil => simp [transferAt] at heq
  | cons s rest ih =>
    obtain ⟨⟨hbound, hrel⟩, hrest⟩ := hv
    cases idx with
    | zero =>
      simp only [transferAt] at heq
      split at heq
      · rename_i hcan
        cases heq
        simp only [canTransfer, Bool.and_eq_true, decide_eq_true_eq] at hcan
        refine ⟨⟨hbound, by dsimp; omega⟩, ?_⟩
        exact validChain_monotone_supply (by dsimp; omega) hrest
      · cases heq
    | succ k =>
      simp only [transferAt, Option.map_eq_some_iff] at heq
      obtain ⟨rest', hsub, rfl⟩ := heq
      exact ⟨⟨hbound, hrel⟩, ih hrest hsub⟩

theorem setHoldAt_preserves {supply : Nat} {ops ops' : List OpSlot}
    {idx : Nat} {openFlag : Bool}
    (hv : ValidChain supply ops)
    (heq : setHoldAt ops idx openFlag = some ops') :
    ValidChain supply ops' := by
  induction ops generalizing supply idx ops' with
  | nil => simp [setHoldAt] at heq
  | cons s rest ih =>
    obtain ⟨⟨hbound, hrel⟩, hrest⟩ := hv
    cases idx with
    | zero =>
      simp only [setHoldAt, Option.some.injEq] at heq
      subst heq
      exact ⟨⟨hbound, hrel⟩, hrest⟩
    | succ k =>
      simp only [setHoldAt, Option.map_eq_some_iff] at heq
      obtain ⟨rest', hsub, rfl⟩ := heq
      exact ⟨⟨hbound, hrel⟩, ih hrest hsub⟩

theorem step_preserves_valid (o : Order) (hv : o.valid) (act : ShopAction) :
    (step o act).valid := by
  unfold step
  cases act with
  | confirm idx good scrap autoRel =>
    simp only [applyAction]
    cases h : confirmAt o.lotSupply o.ops idx good scrap autoRel with
    | none => exact hv
    | some ops' => exact confirmAt_preserves hv h
  | setHold idx openFlag =>
    simp only [applyAction]
    cases h : setHoldAt o.ops idx openFlag with
    | none => exact hv
    | some ops' => exact setHoldAt_preserves hv h
  | transfer idx qty =>
    simp only [applyAction]
    cases h : transferAt o.lotSupply o.ops idx qty with
    | none => exact hv
    | some ops' => exact transferAt_preserves hv h
  | remake qty =>
    simp only [applyAction]
    split
    · exact validChain_monotone_supply (by simp [Order.lotSupply]) hv
    · exact hv
  | scrapAndRemake idx qty =>
    simp only [applyAction]
    split
    · cases h : confirmAt o.lotSupply o.ops idx 0 qty false with
      | none => exact hv
      | some ops' =>
        have hc := confirmAt_preserves hv h
        exact validChain_monotone_supply (by simp [Order.lotSupply]) hc
    · exact hv

def initOrder (planned : Nat) (specs : List (Nat × Nat)) : Order where
  planned := planned
  remake := 0
  ops := specs.map fun (seq, minBatch) => { seq, minSendAhead := minBatch }

theorem initOrder_valid (planned : Nat) (specs : List (Nat × Nat)) :
    (initOrder planned specs).valid := by
  unfold Order.valid Order.lotSupply initOrder
  suffices ∀ supply, ValidChain supply (specs.map fun (seq, minBatch) => { seq, minSendAhead := minBatch }) from
    this (planned + 0)
  induction specs with
  | nil => intro; trivial
  | cons p rest ih =>
    intro supply
    cases p with
    | mk seq minBatch =>
      exact ⟨⟨by simp, by simp⟩, ih 0⟩

theorem replay_valid (planned : Nat) (specs : List (Nat × Nat)) (history : List ShopAction) :
    (history.foldl step (initOrder planned specs)).valid := by
  suffices ∀ o, o.valid → (history.foldl step o).valid from
    this _ (initOrder_valid planned specs)
  induction history with
  | nil => exact fun _ hv => hv
  | cons act rest ih => exact fun o hv => ih _ (step_preserves_valid o hv act)

/- Invariant 1: No-Phantom-Yield across arbitrary confirm, transfer, and remake histories. -/
theorem no_phantom_yield (planned : Nat) (specs : List (Nat × Nat)) (history : List ShopAction)
    (i : Nat) (hi : i < (history.foldl step (initOrder planned specs)).ops.length) :
    let o := history.foldl step (initOrder planned specs)
    o.ops[i].good + o.ops[i].scrap ≤ inputAvailAt o.lotSupply o.ops i :=
  (validChain_getElem (replay_valid planned specs history) i hi).1

/- Invariant 2: Downstream transfer is bounded by confirmed good yield at every operation. -/
theorem transfer_bounded_by_good (planned : Nat) (specs : List (Nat × Nat))
    (history : List ShopAction)
    (i : Nat) (hi : i < (history.foldl step (initOrder planned specs)).ops.length) :
    let o := history.foldl step (initOrder planned specs)
    o.ops[i].released ≤ o.ops[i].good :=
  (validChain_getElem (replay_valid planned specs history) i hi).2

/- Invariant 3: Exact Global Unit Conservation (Partition Identity) across arbitrary histories. -/
theorem exact_unit_conservation (planned : Nat) (specs : List (Nat × Nat))
    (history : List ShopAction) :
    let o := history.foldl step (initOrder planned specs)
    finishedOutput o.lotSupply o.ops + totalScrap o.ops +
      inProcess o.lotSupply o.ops + awaitingTransfer o.ops =
      o.planned + o.remake :=
  chain_conservation _ _ (replay_valid planned specs history)

/- Invariant 4: Inspection hold blocks downstream transfer; send-ahead floor holds
   while final and short-lot remainders flush cleanly without deadlock. -/
theorem hold_blocks_transfer_at (supply : Nat) (ops : List OpSlot) (idx qty : Nat)
    (hi : idx < ops.length) (hclosed : ops[idx].gateOpen = false) :
    transferAt supply ops idx qty = none := by
  induction ops generalizing supply idx with
  | nil => simp at hi
  | cons s rest ih =>
    cases idx with
    | zero =>
      simp only [List.getElem_cons_zero] at hclosed
      simp [transferAt, canTransfer, hclosed]
    | succ k =>
      simp only [List.getElem_cons_succ] at hclosed
      simp [transferAt, ih s.released k (by simpa using hi) hclosed]

theorem hold_blocks_transfer (o : Order) (idx qty : Nat)
    (hi : idx < o.ops.length) (hclosed : o.ops[idx].gateOpen = false) :
    step o (.transfer idx qty) = o := by
  simp [step, applyAction, hold_blocks_transfer_at o.lotSupply o.ops idx qty hi hclosed]

theorem below_send_ahead_rejected (avail : Nat) (s : OpSlot) (qty : Nat)
    (hmin : 0 < s.minSendAhead) (hsmall : qty < s.minSendAhead)
    (hnotFlush : isFinalFlush avail s qty = false) :
    canTransfer avail s qty = false := by
  have h1 : (s.minSendAhead == 0) = false := by
    simp [Nat.ne_of_gt hmin]
  have h2 : decide (qty ≥ s.minSendAhead) = false := by
    simp [Nat.not_le.mpr hsmall]
  simp [canTransfer, h1, h2, hnotFlush]

theorem final_remainder_flush_allowed (avail : Nat) (s : OpSlot)
    (hv : ValidSlot avail s) (hopen : s.gateOpen = true)
    (hpos : s.released < s.good) (hdone : s.good + s.scrap = avail) :
    canTransfer avail s (s.good - s.released) = true := by
  obtain ⟨_, hrel⟩ := hv
  have hrem : avail - (s.good + s.scrap) = 0 := by omega
  have hgt : 0 < s.good - s.released := by omega
  simp [canTransfer, isFinalFlush, hopen, hrel, hrem, hgt]

theorem short_lot_flush_allowed (avail : Nat) (s : OpSlot)
    (hv : ValidSlot avail s) (hopen : s.gateOpen = true)
    (hpos : s.released < s.good)
    (hshort : (s.good - s.released) + (avail - (s.good + s.scrap)) < s.minSendAhead) :
    canTransfer avail s (s.good - s.released) = true := by
  obtain ⟨_, hrel⟩ := hv
  have hgt : 0 < s.good - s.released := by omega
  simp [canTransfer, isFinalFlush, hopen, hrel, hgt, hshort]

/- Invariant 5: Remake monotonicity preserves every invariant without rewriting
   prior confirmations or downstream transfers. -/
theorem remake_preserves_invariants (o : Order) (hv : o.valid) (qty : Nat) (hpos : 0 < qty) :
    let r := step o (.remake qty)
    r.valid ∧ r.ops = o.ops ∧ r.lotSupply = o.lotSupply + qty := by
  have hstep : step o (.remake qty) = { o with remake := o.remake + qty } := by
    simp [step, applyAction, hpos]
  rw [hstep]
  refine ⟨validChain_monotone_supply (by simp [Order.lotSupply]) hv, rfl, ?_⟩
  simp [Order.lotSupply]
  omega

theorem lot_supply_monotonic (o : Order) (act : ShopAction) :
    o.lotSupply ≤ (step o act).lotSupply := by
  unfold step
  cases act with
  | confirm idx good scrap autoRel =>
    simp only [applyAction]
    cases confirmAt o.lotSupply o.ops idx good scrap autoRel <;> simp [Order.lotSupply]
  | setHold idx openFlag =>
    simp only [applyAction]
    cases setHoldAt o.ops idx openFlag <;> simp [Order.lotSupply]
  | transfer idx qty =>
    simp only [applyAction]
    cases transferAt o.lotSupply o.ops idx qty <;> simp [Order.lotSupply]
  | remake qty =>
    simp only [applyAction]
    split <;> simp [Order.lotSupply]
  | scrapAndRemake idx qty =>
    simp only [applyAction]
    split
    · cases confirmAt o.lotSupply o.ops idx 0 qty false <;> simp [Order.lotSupply]
    · simp [Order.lotSupply]

/- Invariant 6: APS transfer-batch non-overtake bounds for sequential operations
   overlapped by send-ahead transfer batch `b` (matching `aps_overlap.rs`). -/
def lastBatch (q b : Nat) : Nat :=
  if q % b = 0 then b else q % b

theorem lastBatch_bounds (q b : Nat) (hq : 0 < q) (hb : 0 < b) :
    0 < lastBatch q b ∧ lastBatch q b ≤ b ∧ lastBatch q b ≤ q := by
  unfold lastBatch
  split
  · rename_i hmod
    have hle : b ≤ q := Nat.le_of_dvd hq (Nat.dvd_of_mod_eq_zero hmod)
    omega
  · rename_i hne
    have hlt : q % b < b := Nat.mod_lt q hb
    have hle : q % b ≤ q := Nat.mod_le q b
    omega

structure OverlapOp where
  setup : Nat
  runPerUnit : Nat

def scheduleOverlap (start1 ready2 q b : Nat) (op1 op2 : OverlapOp) : Nat × Nat :=
  let firstBatch := min q b
  let sendAheadTime := start1 + op1.setup + firstBatch * op1.runPerUnit
  let end1 := start1 + op1.setup + q * op1.runPerUnit
  let start2 := max ready2 sendAheadTime
  let active2 := op2.setup + q * op2.runPerUnit
  let tailMin := min active2 (lastBatch q b * op2.runPerUnit)
  let headMin := active2 - tailMin
  let afterHead := start2 + headMin
  let tailStart := max afterHead end1
  let end2 := tailStart + tailMin
  (start2, end2)

theorem overlap_start_after_first_batch (start1 ready2 q b : Nat) (op1 op2 : OverlapOp) :
    start1 + op1.setup + min q b * op1.runPerUnit ≤
      (scheduleOverlap start1 ready2 q b op1 op2).1 := by
  simp only [scheduleOverlap]
  exact Nat.le_max_right _ _

theorem overlap_non_overtake_tail (start1 ready2 q b : Nat) (op1 op2 : OverlapOp)
    (hq : 0 < q) (hb : 0 < b) :
    start1 + op1.setup + q * op1.runPerUnit + lastBatch q b * op2.runPerUnit ≤
      (scheduleOverlap start1 ready2 q b op1 op2).2 := by
  have hlb := (lastBatch_bounds q b hq hb).2.2
  have hmul : lastBatch q b * op2.runPerUnit ≤ q * op2.runPerUnit :=
    Nat.mul_le_mul_right op2.runPerUnit hlb
  have hmin : min (op2.setup + q * op2.runPerUnit) (lastBatch q b * op2.runPerUnit) =
      lastBatch q b * op2.runPerUnit :=
    Nat.min_eq_right (by omega)
  simp only [scheduleOverlap, hmin]
  have hmax : start1 + op1.setup + q * op1.runPerUnit ≤
      max (max ready2 (start1 + op1.setup + min q b * op1.runPerUnit) +
        (op2.setup + q * op2.runPerUnit - lastBatch q b * op2.runPerUnit))
        (start1 + op1.setup + q * op1.runPerUnit) :=
    Nat.le_max_right _ _
  omega

theorem overlap_preserves_full_duration (start1 ready2 q b : Nat) (op1 op2 : OverlapOp) :
    (scheduleOverlap start1 ready2 q b op1 op2).1 + op2.setup + q * op2.runPerUnit ≤
      (scheduleOverlap start1 ready2 q b op1 op2).2 := by
  simp only [scheduleOverlap]
  have hle : min (op2.setup + q * op2.runPerUnit) (lastBatch q b * op2.runPerUnit) ≤
      op2.setup + q * op2.runPerUnit := Nat.min_le_left _ _
  have hmax : max ready2 (start1 + op1.setup + min q b * op1.runPerUnit) +
      (op2.setup + q * op2.runPerUnit -
        min (op2.setup + q * op2.runPerUnit) (lastBatch q b * op2.runPerUnit)) ≤
      max (max ready2 (start1 + op1.setup + min q b * op1.runPerUnit) +
        (op2.setup + q * op2.runPerUnit -
          min (op2.setup + q * op2.runPerUnit) (lastBatch q b * op2.runPerUnit)))
        (start1 + op1.setup + q * op1.runPerUnit) :=
    Nat.le_max_left _ _
  omega

theorem overlap_full_lot_is_sequential (start1 ready2 q b : Nat) (op1 op2 : OverlapOp)
    (hfull : q ≤ b) :
    let res := scheduleOverlap start1 ready2 q b op1 op2
    start1 + op1.setup + q * op1.runPerUnit ≤ res.1 ∧
    start1 + op1.setup + q * op1.runPerUnit + op2.setup + q * op2.runPerUnit ≤ res.2 := by
  have hstart := overlap_start_after_first_batch start1 ready2 q b op1 op2
  have hdur := overlap_preserves_full_duration start1 ready2 q b op1 op2
  rw [Nat.min_eq_left hfull] at hstart
  exact ⟨hstart, by omega⟩

/- Executable comparison histories for `bomcad-ops`. -/
structure Observation where
  action : ShopAction
  outcome : String
  lotSupply : Nat
  ops : List OpSlot
  finished : Nat
  totalScrap : Nat
  inProcess : Nat
  awaitingTransfer : Nat
  deriving Lean.ToJson

structure Scenario where
  name : String
  planned : Nat
  specs : List (Nat × Nat)
  steps : List Observation
  deriving Lean.ToJson

def runScenario (name : String) (planned : Nat) (specs : List (Nat × Nat))
    (actions : List ShopAction) : Scenario := Id.run do
  let mut o := initOrder planned specs
  let mut rows := []
  for act in actions do
    let (outcome, next) := match applyAction o act with
      | some o' => ("accepted", o')
      | none => ("rejected", o)
    o := next
    rows := {
      action := act,
      outcome,
      lotSupply := o.lotSupply,
      ops := o.ops,
      finished := finishedOutput o.lotSupply o.ops,
      totalScrap := totalScrap o.ops,
      inProcess := inProcess o.lotSupply o.ops,
      awaitingTransfer := awaitingTransfer o.ops
    } :: rows
  return { name, planned, specs, steps := rows.reverse }

def scenarios : List Scenario := [
  runScenario "two_op_partial_hold_flush_remake" 10 [(10, 4), (20, 0)] [
    .confirm 0 6 0 false,
    .confirm 1 1 0 false,
    .setHold 0 false,
    .transfer 0 4,
    .setHold 0 true,
    .transfer 0 2,
    .transfer 0 4,
    .confirm 1 4 0 false,
    .confirm 1 1 0 false,
    .confirm 0 3 1 false,
    .transfer 0 4,
    .transfer 0 1,
    .scrapAndRemake 1 1,
    .confirm 0 1 0 false,
    .transfer 0 1,
    .confirm 1 5 0 false,
    .transfer 1 9
  ],
  runScenario "short_lot_hold_and_flush" 3 [(10, 5), (20, 0)] [
    .confirm 0 2 0 false,
    .transfer 0 1,
    .setHold 0 false,
    .transfer 0 2,
    .setHold 0 true,
    .transfer 0 2,
    .confirm 1 2 0 false,
    .confirm 0 1 0 false,
    .transfer 0 1,
    .confirm 1 1 0 false,
    .transfer 1 3
  ],
  runScenario "three_op_staggered_remake" 8 [(10, 3), (20, 2), (30, 0)] [
    .confirm 0 5 0 false,
    .transfer 0 3,
    .confirm 1 2 1 false,
    .transfer 1 2,
    .confirm 2 2 0 false,
    .confirm 0 3 0 false,
    .transfer 0 3,
    .transfer 0 2,
    .scrapAndRemake 1 1,
    .confirm 0 1 0 false,
    .transfer 0 1,
    .confirm 1 5 0 false,
    .transfer 1 5,
    .confirm 2 5 0 false,
    .transfer 2 7
  ]
]

structure OverlapCase where
  qty : Nat
  batch : Nat
  setup1 : Nat
  run1 : Nat
  setup2 : Nat
  run2 : Nat
  lastBatch : Nat
  start2 : Nat
  end2 : Nat
  deriving Lean.ToJson

def overlapCases : List OverlapCase :=
  let inputs : List (Nat × Nat × Nat × Nat × Nat × Nat) := [
    (20, 5, 10, 8, 10, 2),
    (20, 5, 10, 2, 10, 8),
    (7, 3, 5, 6, 5, 4),
    (3, 5, 10, 10, 10, 10),
    (12, 4, 0, 5, 0, 5),
    (10, 10, 15, 6, 15, 4)
  ]
  inputs.map fun (q, b, s1, r1, s2, r2) =>
    let res := scheduleOverlap 0 0 q b ⟨s1, r1⟩ ⟨s2, r2⟩
    { qty := q, batch := b, setup1 := s1, run1 := r1, setup2 := s2, run2 := r2,
      lastBatch := lastBatch q b, start2 := res.1, end2 := res.2 }

end ShopFloor

def main : IO Unit :=
  IO.println (Lean.Json.mkObj [
    ("scenarios", Lean.toJson ShopFloor.scenarios),
    ("overlap", Lean.toJson ShopFloor.overlapCases)
  ]).compress
