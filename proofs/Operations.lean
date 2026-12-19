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

/- Two receipts in order. Each unit carries its own cost until it leaves. -/
def cost (first a b n : Nat) := min n first * a + (n - first) * b

theorem fifo (first second a b n : Nat) (h : n ≤ first + second) :
    (n - first > 0 → min n first = first) ∧
    cost first a b n + (first - n) * a + (second - (n - first)) * b =
      first * a + second * b := by
  have i := congrArg (· * a) (show min n first + (first - n) = first by omega)
  have j := congrArg (· * b) (show n - first + (second - (n - first)) = second by omega)
  simp only [Nat.add_mul] at i j
  unfold cost
  omega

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
  for m in [Move.receive 10, .receive 10, .reserve 12, .reserve 9, .ship 9,
            .release 2, .issue 10, .restore 10, .release 10, .ship 14, .returnGoods 14] do
    s := move s m
    let value := cost 10 10 20
    rows := [s.shelf, s.held, s.free, value s.received - value (s.work + s.sold),
             value s.work, value s.sold] :: rows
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
    ("stock", Lean.toJson warehouse), ("purchase", Lean.toJson purchase),
    ("sale", Lean.toJson sale), ("production", Lean.toJson production)]).compress
