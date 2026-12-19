import Std
import Lean.Data.Json

namespace Group

/- Receivable in foreign units. Basis is the original reporting value still
   open. Carrying value also includes unrealized exchange movements. -/
structure Position where
  units : Nat
  basis : Int
  carrying : Int
  cash : Int := 0
  realized : Int := 0

def Position.unrealized (p : Position) := p.carrying - p.basis

def reconciled (face : Int) (p : Position) :=
  p.cash + p.carrying = face + p.realized + p.unrealized

def revalue (p : Position) (closing : Int) := { p with carrying := closing }

theorem revaluation (face : Int) (p : Position) (h : reconciled face p) (closing : Int) :
    reconciled face (revalue p closing) ∧
    (revalue p closing).unrealized - p.unrealized = closing - p.carrying := by
  simp only [reconciled, Position.unrealized, revalue] at *
  omega

/- Partial settlements supply the apportioned values after currency rounding.
   The final settlement takes the entire remainder, including any odd cent. -/
def receive (p : Position) (n : Nat) (cash basis carrying : Int) : Position :=
  if n = 0 ∨ n > p.units then p else
  let final := n = p.units
  let released := if final then p.basis else basis
  ⟨p.units - n, p.basis - released,
   p.carrying - (if final then p.carrying else carrying),
   p.cash + cash, p.realized + cash - released⟩

theorem partial_settlement (face : Int) (p : Position) (h : reconciled face p)
    (n : Nat) (cash basis carrying : Int) :
    reconciled face (receive p n cash basis carrying) := by
  unfold receive
  split
  · exact h
  · simp only [reconciled, Position.unrealized] at *
    omega

theorem final_settlement (face : Int) (p : Position) (h : reconciled face p)
    (openUnits : p.units > 0) (cash basis carrying : Int) :
    let t := receive p p.units cash basis carrying
    t.units = 0 ∧ t.carrying = 0 ∧ t.unrealized = 0 ∧ t.realized = t.cash - face := by
  simp [receive, Nat.ne_of_gt openUnits, Position.unrealized]
  simp only [reconciled, Position.unrealized] at h
  omega

def common (a b : Int) :=
  if a > 0 ∧ b > 0 then min a b else if a < 0 ∧ b < 0 then max a b else 0

theorem offset (a b : Int) :
    let m := common a b
    (a - m) - (b - m) = a - b ∧
    min 0 a ≤ m ∧ m ≤ max 0 a ∧ min 0 b ≤ m ∧ m ≤ max 0 b ∧
    (a - m = 0 ∨ b - m = 0 ∨ (a < 0 ∧ b > 0) ∨ (a > 0 ∧ b < 0)) := by
  simp only [common]
  split
  · omega
  · split <;> omega

structure Side where
  company : Nat
  partner : Nat
  value : Int

def eliminate (seller buyer : Side) :=
  if seller.company = buyer.partner ∧ seller.partner = buyer.company ∧
    seller.company ≠ buyer.company then common seller.value buyer.value else 0

theorem separate (a b : Side)
    (wrong : a.company ≠ b.partner ∨ a.partner ≠ b.company ∨ a.company = b.company) :
    eliminate a b = 0 := by
  unfold eliminate
  split <;> omega

theorem balanced (assets liabilities equity matched profit : Int)
    (h : assets = liabilities + equity) :
    assets - matched - profit = (liabilities - matched) + (equity - profit) := by
  omega

def fx : List (List Int) :=
  let issue : Position := ⟨100, 100 * 110, 100 * 110, 0, 0⟩
  let close := revalue issue (100 * 114)
  let paid := receive close 40 (40 * 115) (40 * 110) (40 * 114)
  let done := receive paid 60 (60 * 108) 0 0
  [issue, close, paid, done].map fun p =>
    [p.units * 100, p.carrying, p.cash, p.realized, p.unrealized]

def reports : List (List Int) :=
  let amounts : List Int := [-12000, -8000, 0, 8000, 12000]
  amounts.flatMap fun a => amounts.flatMap fun b =>
    [0, 10000].map fun c =>
      let sale : Side := ⟨1, 2, a⟩
      let m := eliminate sale ⟨2, 1, b⟩ + eliminate sale ⟨3, 1, c⟩
      [a, b, c, m, a - m, b + c - m]

end Group

def main : IO Unit := IO.println (Lean.Json.mkObj [
  ("fx", Lean.toJson Group.fx), ("reports", Lean.toJson Group.reports)]).compress
