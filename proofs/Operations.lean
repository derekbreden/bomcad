import Std
import Lean.Data.Json

namespace Operations

/- One item, whole units. A unit held for a job remains on the shelf until issue.
   Each return here undoes an outstanding issue or delivery. -/
structure Stock where
  received : Nat := 0
  held : Nat := 0
  work : Nat := 0
  sold : Nat := 0

def Stock.shelf (s : Stock) := s.received - s.work - s.sold
def Stock.free (s : Stock) := s.shelf - s.held
def Stock.valid (s : Stock) := s.work + s.sold + s.held ≤ s.received

inductive Move
  | receive (n : Nat) | reserve (n : Nat) | release (n : Nat)
  | issue (n : Nat) | restore (n : Nat) | ship (n : Nat) | returnGoods (n : Nat)

def move (s : Stock) : Move → Stock
  | .receive n => { s with received := s.received + n }
  | .reserve n => if n ≤ s.free then { s with held := s.held + n } else s
  | .release n => if n ≤ s.held then { s with held := s.held - n } else s
  | .issue n => if n ≤ s.held then { s with held := s.held - n, work := s.work + n } else s
  | .restore n => if n ≤ s.work then { s with held := s.held + n, work := s.work - n } else s
  | .ship n => if n ≤ s.free then { s with sold := s.sold + n } else s
  | .returnGoods n => if n ≤ s.sold then { s with sold := s.sold - n } else s

theorem stock_safe (s : Stock) (ok : s.valid) (m : Move) : (move s m).valid := by
  cases m <;> simp only [move] <;> try split
  all_goals simp only [Stock.free, Stock.shelf, Stock.valid] at * <;> omega

theorem inventory (history : List Move) :
    let s := history.foldl move {}
    s.free + s.held + s.work + s.sold = s.received := by
  suffices ∀ t, t.valid → (history.foldl move t).valid by
    have h := this {} (by simp [Stock.valid])
    simp only [Stock.valid, Stock.free, Stock.shelf] at *
    omega
  induction history with
  | nil => exact fun _ h => h
  | cons m _ ih => exact fun s h => ih _ (stock_safe s h m)

theorem restore_issue (s : Stock) (n : Nat) (h : n ≤ s.held) :
    move (move s (.issue n)) (.restore n) = s := by
  simp [move, h, Nat.sub_add_cancel]

/- Arbitrary-length FIFO cost layers. Receipts append at the tail;
   issues consume from the oldest layer at the head first. -/
structure Layer where
  qty : Nat
  unitCost : Nat
  deriving DecidableEq, Repr

def layerQty : List Layer → Nat
  | [] => 0
  | l :: rest => l.qty + layerQty rest

def layerValue : List Layer → Nat
  | [] => 0
  | l :: rest => l.qty * l.unitCost + layerValue rest

def receiveLayer (layers : List Layer) (qty unitCost : Nat) : List Layer :=
  if qty = 0 then layers else layers ++ [⟨qty, unitCost⟩]

def consumeLayers : List Layer → Nat → List Layer × Nat
  | [], _ => ([], 0)
  | l :: rest, 0 => (l :: rest, 0)
  | l :: rest, n =>
    if n < l.qty then
      (⟨l.qty - n, l.unitCost⟩ :: rest, n * l.unitCost)
    else
      let (rem, restCost) := consumeLayers rest (n - l.qty)
      (rem, l.qty * l.unitCost + restCost)

theorem layerQty_append (a b : List Layer) :
    layerQty (a ++ b) = layerQty a + layerQty b := by
  induction a with
  | nil => simp [layerQty]
  | cons l rest ih => simp [layerQty, ih, Nat.add_assoc]

theorem layerValue_append (a b : List Layer) :
    layerValue (a ++ b) = layerValue a + layerValue b := by
  induction a with
  | nil => simp [layerValue]
  | cons l rest ih => simp [layerValue, ih, Nat.add_assoc]

theorem receive_conserves (layers : List Layer) (qty unitCost : Nat) :
    layerQty (receiveLayer layers qty unitCost) = layerQty layers + qty ∧
    layerValue (receiveLayer layers qty unitCost) = layerValue layers + qty * unitCost := by
  unfold receiveLayer
  split
  · subst_vars
    simp
  · simp [layerQty_append, layerValue_append, layerQty, layerValue]

theorem consume_conserves (layers : List Layer) (n : Nat) (h : n ≤ layerQty layers) :
    let (rem, issued) := consumeLayers layers n
    layerQty rem + n = layerQty layers ∧
    layerValue rem + issued = layerValue layers := by
  induction layers generalizing n with
  | nil =>
    simp [layerQty] at h
    subst h
    simp [consumeLayers, layerQty, layerValue]
  | cons l rest ih =>
    cases n with
    | zero =>
      simp [consumeLayers, layerQty, layerValue]
    | succ m =>
      simp only [consumeLayers]
      split
      · rename_i hlt
        simp only [layerQty, layerValue]
        have hmul := congrArg (· * l.unitCost) (show (l.qty - (m + 1)) + (m + 1) = l.qty by omega)
        simp only [Nat.add_mul] at hmul ⊢
        omega
      · rename_i hge
        have hrest : m + 1 - l.qty ≤ layerQty rest := by
          simp only [layerQty] at h
          omega
        have sub := ih (m + 1 - l.qty) hrest
        simp only [layerQty, layerValue] at *
        omega

theorem consume_head_first (l : Layer) (rest : List Layer) (n : Nat)
    (hpos : 0 < n) (hlt : n < l.qty) :
    consumeLayers (l :: rest) n = (⟨l.qty - n, l.unitCost⟩ :: rest, n * l.unitCost) := by
  cases n with
  | zero => omega
  | succ m => simp [consumeLayers, hlt]

theorem consume_exhausts_head (l : Layer) (rest : List Layer) (n : Nat)
    (hpos : 0 < n) (hle : l.qty ≤ n) :
    let (rem, restCost) := consumeLayers rest (n - l.qty)
    consumeLayers (l :: rest) n = (rem, l.qty * l.unitCost + restCost) := by
  cases n with
  | zero => omega
  | succ m => simp [consumeLayers, Nat.not_lt.mpr hle]

structure FifoState where
  layers : List Layer := []
  receivedQty : Nat := 0
  receivedValue : Nat := 0
  issuedQty : Nat := 0
  issuedValue : Nat := 0

inductive FifoOp
  | receive (qty unitCost : Nat)
  | issue (qty : Nat)

def fifoStep (s : FifoState) : FifoOp → FifoState
  | .receive qty cost =>
    { s with
      layers := receiveLayer s.layers qty cost
      receivedQty := s.receivedQty + qty
      receivedValue := s.receivedValue + qty * cost }
  | .issue qty =>
    if qty ≤ layerQty s.layers then
      let (rem, issued) := consumeLayers s.layers qty
      { s with
        layers := rem
        issuedQty := s.issuedQty + qty
        issuedValue := s.issuedValue + issued }
    else s

theorem fifo_step_conserves (s : FifoState) (op : FifoOp)
    (hq : layerQty s.layers + s.issuedQty = s.receivedQty)
    (hv : layerValue s.layers + s.issuedValue = s.receivedValue) :
    let t := fifoStep s op
    layerQty t.layers + t.issuedQty = t.receivedQty ∧
    layerValue t.layers + t.issuedValue = t.receivedValue := by
  cases op with
  | receive qty cost =>
    have ⟨rq, rv⟩ := receive_conserves s.layers qty cost
    simp only [fifoStep]
    omega
  | issue qty =>
    simp only [fifoStep]
    split
    · rename_i hfit
      have ⟨cq, cv⟩ := consume_conserves s.layers qty hfit
      dsimp at cq cv ⊢
      omega
    · exact ⟨hq, hv⟩

theorem fifo_replay_conserves (ops : List FifoOp) :
    let s := ops.foldl fifoStep {}
    layerQty s.layers + s.issuedQty = s.receivedQty ∧
    layerValue s.layers + s.issuedValue = s.receivedValue := by
  suffices ∀ s, layerQty s.layers + s.issuedQty = s.receivedQty →
      layerValue s.layers + s.issuedValue = s.receivedValue →
      let t := ops.foldl fifoStep s
      layerQty t.layers + t.issuedQty = t.receivedQty ∧
      layerValue t.layers + t.issuedValue = t.receivedValue from
    this {} (by simp [layerQty]) (by simp [layerValue])
  induction ops with
  | nil => exact fun _ hq hv => ⟨hq, hv⟩
  | cons op rest ih =>
    intro s hq hv
    have ⟨nq, nv⟩ := fifo_step_conserves s op hq hv
    exact ih (fifoStep s op) nq nv

structure Line where
  ordered : Nat
  filled : Nat := 0
  billed : Nat := 0

def fill (l : Line) (n : Nat) :=
  if n + l.filled ≤ l.ordered then { l with filled := l.filled + n } else l

def bill (l : Line) (n : Nat) (advance : Bool) :=
  let limit := if advance then l.ordered else l.filled
  if l.billed + n ≤ limit then { l with billed := l.billed + n } else l

theorem strict_match (l : Line) (n m : Nat) (h : l.billed ≤ l.filled) (k : l.filled ≤ l.ordered) :
    let r := bill (fill l n) m false
    r.billed ≤ r.filled ∧ r.filled ≤ r.ordered := by
  by_cases f : n + l.filled ≤ l.ordered <;> by_cases b : l.billed + m ≤ l.filled + n <;>
    by_cases c : l.billed + m ≤ l.filled <;> simp [fill, f, bill, b, c] <;> omega

theorem advance_limit (l : Line) (n : Nat) (h : l.billed ≤ l.ordered) :
    (bill l n true).billed ≤ l.ordered ∧ (bill l n true).filled = l.filled := by
  by_cases b : l.billed + n ≤ l.ordered <;> simp [bill, b] <;> omega

def collect (due payment : Nat) := if payment ≤ due then due - payment else due

theorem settlement (due payment : Nat) :
    collect due payment + (if payment ≤ due then payment else 0) = due := by
  unfold collect
  split <;> omega

structure Job where
  material : Int
  labor : Int
  machine : Int
  scrap : Nat
  good : Nat
  standard : Int

def Job.variance (j : Job) :=
  j.material + j.labor + j.machine - ((j.scrap : Int) + j.good) * j.standard

theorem finished_cost (j : Job) :
    j.material + j.labor + j.machine =
      j.scrap * j.standard + j.good * j.standard + j.variance := by
  simp only [Job.variance, Int.add_mul]
  omega

def warehouse : List (List Nat) := Id.run do
  let mut s : Stock := {}
  let mut rows := []
  let layers : List Layer := [⟨10, 10⟩, ⟨10, 20⟩]
  let value (n : Nat) := (consumeLayers layers n).2
  for m in [Move.receive 10, .receive 10, .reserve 12, .reserve 9, .ship 9,
            .release 2, .issue 10, .restore 10, .release 10, .ship 14, .returnGoods 14] do
    s := move s m
    rows := [s.shelf, s.held, s.free, value s.received - value (s.work + s.sold),
             value s.work, value s.sold] :: rows
  return rows.reverse

def fifoHistory : List (List Nat) := Id.run do
  let mut s : FifoState := {}
  let mut rows := []
  let ops : List FifoOp := [
    .receive 5 10,
    .receive 7 15,
    .receive 4 25,
    .issue 8,
    .receive 6 30,
    .issue 9,
    .issue 6,
    .issue 5
  ]
  for op in ops do
    s := fifoStep s op
    rows := [layerQty s.layers, layerValue s.layers, s.issuedValue, s.layers.length] :: rows
  return rows.reverse

def purchase : List (List Nat) :=
  let receipt := fill ⟨10, 0, 0⟩ 6
  let billedLine := bill receipt 4 false
  [receipt, billedLine, bill billedLine 3 false].map fun l =>
    [l.ordered, l.filled, l.billed, l.filled - l.billed]

def sale : List (List Nat) :=
  let l := bill (fill ⟨2, 0, 0⟩ 2) 2 false
  let net := l.billed * 8448000
  let total := net + net * 16 / 100
  let costOfGoods := l.filled * 5500000
  let after := collect total 10000000
  [total, after, collect after 9599360].map fun due =>
    [l.ordered, l.filled, l.billed, net, total, costOfGoods, net - costOfGoods, due]

def production : List (List Int) :=
  let j : Job := ⟨20 * 15 + 5 * 40, 3 * 60 + 2 * 75, 2 * 30 + 2 * 45, 1, 9, 100⟩
  [[j.good, j.scrap, j.material, j.labor, j.machine, j.scrap * j.standard,
    j.good * j.standard, j.variance, 0]]

end Operations

open Operations in
def main : IO Unit := IO.println (Lean.Json.mkObj [
    ("stock", Lean.toJson warehouse), ("fifo", Lean.toJson fifoHistory),
    ("purchase", Lean.toJson purchase), ("sale", Lean.toJson sale),
    ("production", Lean.toJson production)]).compress
