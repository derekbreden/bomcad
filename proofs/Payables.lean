import Std
import Lean.Data.Json

/- One vendor and currency. Amounts are counts of minor units.
   A face amount of zero means the document has never been issued. -/
namespace Payables

inductive Document
  | bill (id : Nat)
  | credit (id : Nat)
  deriving DecidableEq, Lean.ToJson

inductive Settlement
  | payment (id bill cents : Nat)
  | application (credit bill cents : Nat)

structure Books where
  face : Document → Nat
  remaining : Document → Nat
  journal : List Settlement

def empty : Books := ⟨fun _ => 0, fun _ => 0, []⟩

/- Read each settlement independently from the journal. A payment counts
   against one bill. An application counts against both documents. -/
def spent (d : Document) : List Settlement → Nat
  | [] => 0
  | .payment _ b n :: rest =>
      (if d = .bill b then n else 0) + spent d rest
  | .application c b n :: rest =>
      (if d = .bill b ∨ d = .credit c then n else 0) + spent d rest

def Balanced (s : Books) : Prop :=
  ∀ d, s.remaining d + spent d s.journal = s.face d

def issue (s : Books) (d : Document) (n : Nat) : Books :=
  if s.face d = 0 ∧ 0 < n then
    { s with
      face i := if i = d then n else s.face i
      remaining i := if i = d then n else s.remaining i }
  else s

def paid (s : Books) (id : Nat) : Bool :=
  s.journal.any fun
    | .payment key _ _ => key == id
    | .application .. => false

def pay (s : Books) (id b n : Nat) : Books :=
  if ¬paid s id ∧ 0 < n ∧ n ≤ s.remaining (.bill b) then
    { s with
      remaining i := if i = .bill b then s.remaining i - n else s.remaining i
      journal := .payment id b n :: s.journal }
  else s

def applyCredit (s : Books) (c b n : Nat) : Books :=
  if 0 < n ∧ n ≤ s.remaining (.bill b) ∧ n ≤ s.remaining (.credit c) then
    { s with
      remaining i := match i with
        | .bill k => if k = b then s.remaining i - n else s.remaining i
        | .credit k => if k = c then s.remaining i - n else s.remaining i
      journal := .application c b n :: s.journal }
  else s

def creditBill (s : Books) (c b n : Nat) : Books :=
  if s.face (.credit c) = 0 ∧ 0 < n ∧ n ≤ s.remaining (.bill b) then
    applyCredit (issue s (.credit c) n) c b n
  else s

theorem issue_balances (h : Balanced s) (doc : Document) (n : Nat) :
    Balanced (issue s doc n) := by
  unfold issue
  split
  · intro d
    specialize h d
    by_cases hd : d = doc
    · subst d
      simp
      omega
    · simpa [hd]
  · exact h

theorem payment_balances (h : Balanced s) (id b n : Nat) :
    Balanced (pay s id b n) := by
  unfold pay
  split
  · intro d
    specialize h d
    by_cases hd : d = .bill b
    · subst d
      simp [spent]
      omega
    · simpa [spent, hd]
  · exact h

theorem application_balances (h : Balanced s) (c b n : Nat) :
    Balanced (applyCredit s c b n) := by
  unfold applyCredit
  split
  · intro d
    specialize h d
    cases d <;> simp [spent] <;> split <;> simp_all <;> omega
  · exact h

inductive Action
  | record (d : Document) (n : Nat)
  | payment (id b n : Nat)
  | application (c b n : Nat)
  | creditBill (c b n : Nat)
  deriving Lean.ToJson

def post (s : Books) : Action → Books
  | .record d n => issue s d n
  | .payment id b n => pay s id b n
  | .application c b n => applyCredit s c b n
  | .creditBill c b n => creditBill s c b n

structure Request where
  action : Action
  committed : Bool

def step (s : Books) (r : Request) : Books :=
  if r.committed then post s r.action else s

theorem preserves (h : Balanced s) (r : Request) : Balanced (step s r) := by
  unfold step
  split
  · cases r.action with
    | record d n => exact issue_balances h d n
    | payment id b n => exact payment_balances h id b n
    | application c b n => exact application_balances h c b n
    | creditBill c b n =>
      simp only [post, creditBill]
      split
      · exact application_balances (issue_balances h _ _) _ _ _
      · exact h
  · exact h

theorem replay (history : List Request) : Balanced (history.foldl step empty) := by
  suffices ∀ s, Balanced s → Balanced (history.foldl step s) from
    this empty (by simp [Balanced, empty, spent])
  induction history with
  | nil => exact fun _ h => h
  | cons r rest ih => exact fun _ h => ih _ (preserves h r)

theorem never_overspent (history : List Request) (d : Document) :
    let s := history.foldl step empty
    spent d s.journal ≤ s.face d ∧ s.remaining d ≤ s.face d := by
  have h := replay history d
  dsimp
  omega

/- Sum the first n bill slots less the first n credit slots. The signed
   result can be negative when the vendor owes the company money. -/
def net (f : Document → Nat) : Nat → Int
  | 0 => 0
  | n + 1 => net f n + f (.bill n) - f (.credit n)

def cashPaid : List Settlement → Nat
  | [] => 0
  | .payment _ _ amount :: rest => amount + cashPaid rest
  | .application .. :: rest => cashPaid rest

def covered (n : Nat) : Settlement → Prop
  | .payment _ b _ => b < n
  | .application c b _ => c < n ∧ b < n

theorem contribution (e : Settlement) (rest : List Settlement) (n : Nat) :
    net (fun d => spent d (e :: rest)) n - net (fun d => spent d rest) n =
      match e with
      | .payment _ b a => if b < n then (a : Int) else 0
      | .application c b a =>
        (if b < n then (a : Int) else 0) - (if c < n then (a : Int) else 0) := by
  induction n with
  | zero => cases e <;> simp [net]
  | succ n ih =>
    cases e <;> simp [net, spent] at *
    all_goals split <;> first | omega | (split <;> omega)

theorem net_spent (j : List Settlement) (n : Nat) (all : ∀ e ∈ j, covered n e) :
    net (fun d => spent d j) n = cashPaid j := by
  induction j with
  | nil =>
    induction n with
    | zero => rfl
    | succ n ih =>
      specialize ih (by simp)
      simpa [net, spent] using ih
  | cons e rest ih =>
    have part := contribution e rest n
    specialize ih (by intros; apply all; simp_all)
    have bounds := all e (by simp)
    cases e <;> simp [covered] at bounds <;> simp [bounds, cashPaid] at * <;> omega

theorem net_payable (history : List Request) (n : Nat) :
    let s := history.foldl step empty
    (∀ e ∈ s.journal, covered n e) →
    net s.remaining n + cashPaid s.journal = net s.face n := by
  intro s all
  rw [← net_spent _ _ all]
  clear all
  induction n with
  | zero => rfl
  | succ n ih =>
    have bill := replay history (.bill n)
    have credit := replay history (.credit n)
    change s.remaining _ + spent _ s.journal = s.face _ at bill credit
    simp only [net]
    omega

theorem payment_once (s : Books) (id b n : Nat) :
    pay (pay s id b n) id b n = pay s id b n := by
  unfold pay
  split
  · simp [paid]
  · simp_all

theorem oversized_credit (s : Books) (c b n : Nat) (large : s.remaining (.bill b) < n) :
    creditBill s c b n = s := by
  simp [creditBill, Nat.not_le.mpr large]

theorem credit_applied_in_full (s : Books) (c b n : Nat)
    (fresh : s.face (.credit c) = 0) (pos : 0 < n) (fits : n ≤ s.remaining (.bill b)) :
    let t := creditBill s c b n
    t.face (.credit c) = n ∧ t.remaining (.credit c) = 0 ∧
    t.remaining (.bill b) + n = s.remaining (.bill b) ∧
    t.journal = .application c b n :: s.journal ∧
    creditBill t c b n = t := by
  simp [creditBill, issue, applyCredit, fresh, pos, fits, Nat.ne_of_gt pos]

theorem last_payment_blocks_credit (s : Books) (id c b n : Nat)
    (fresh : paid s id = false) (pos : 0 < n) (due : s.remaining (.bill b) = n) :
    let t := pay s id b n
    t.remaining (.bill b) = 0 ∧ creditBill t c b n = t := by
  simp [pay, creditBill, fresh, pos, due, Nat.not_le.mpr pos]

theorem last_credit_blocks_payment (s : Books) (id c b n : Nat)
    (fresh : s.face (.credit c) = 0) (pos : 0 < n) (due : s.remaining (.bill b) = n) :
    let t := creditBill s c b n
    t.remaining (.bill b) = 0 ∧ pay t id b n = t := by
  have h := (credit_applied_in_full s c b n fresh pos (by omega)).2.2.1
  have closed : (creditBill s c b n).remaining (.bill b) = 0 := by omega
  simp [pay, closed, Nat.not_le.mpr pos]

theorem partial_application (s : Books) (c b n : Nat)
    (pos : 0 < n) (due : n ≤ s.remaining (.bill b)) (available : n ≤ s.remaining (.credit c)) :
    let t := applyCredit s c b n
    t.remaining (.bill b) + n = s.remaining (.bill b) ∧
    t.remaining (.credit c) + n = s.remaining (.credit c) ∧
    (∀ i, i ≠ b → t.remaining (.bill i) = s.remaining (.bill i)) ∧
    (∀ i, i ≠ c → t.remaining (.credit i) = s.remaining (.credit i)) := by
  simp [applyCredit, pos, due, available]
  constructor <;> intros <;> simp_all

theorem exhausted_credit (s : Books) (c b n : Nat)
    (pos : 0 < n) (due : n ≤ s.remaining (.bill b)) (available : s.remaining (.credit c) = n) :
    let t := applyCredit s c b n
    ∀ other amount, applyCredit t c other amount = t := by
  have h := (partial_application s c b n pos due (by omega)).2.1
  have used : (applyCredit s c b n).remaining (.credit c) = 0 := by omega
  intro t other amount
  unfold applyCredit
  split
  · change t.remaining (.credit c) = 0 at used
    omega
  · rfl

/- Executable examples for the Books comparison. Bill and credit numbers
   index the two columns for each kind of document. -/
structure Observation where
  action : Action
  bills : List Nat
  credits : List Nat
  cash : Nat
  payable : Int
  deriving Lean.ToJson

def observations (actions : List Action) : List Observation := Id.run do
  let mut s := empty
  let mut rows := []
  for action in actions do
    s := post s action
    let cash := cashPaid s.journal
    rows := { action, cash, payable := net s.face 2 - cash
              bills := [0, 1].map fun i => s.remaining (.bill i)
              credits := [0, 1].map fun i => s.remaining (.credit i) } :: rows
  return rows.reverse

def examples : List (List Action) :=
  let start : List Action := [.record (.bill 0) 10000, .payment 0 0 6000]
  let lastCash : Action := .payment 1 0 4000
  let lastCredit : Action := .creditBill 0 0 4000
  let finish : List (List Action) := [1, 1500, 3999, 4000, 4001].flatMap fun n =>
    [[.creditBill 0 0 n, .payment 1 0 (4000 - n)],
     [.payment 1 0 n, .creditBill 0 0 (4000 - n)]]
  let cases : List (List Action) := [
    [lastCash, lastCredit], [lastCredit, lastCash],
    [.creditBill 0 0 5000, .creditBill 0 0 2500, .creditBill 0 0 2500,
     .payment 0 0 6000, .payment 1 0 1501, .payment 1 0 1500],
    [.record (.bill 1) 8000, .record (.credit 0) 5000, .application 0 0 4001,
     .application 0 0 2500, .application 0 1 2501, .application 0 1 2500,
     .application 0 0 1, .payment 1 0 1500, .payment 1 0 1500,
     .creditBill 1 1 5500],
    [.record (.credit 0) 6000, .application 0 0 4000,
     .record (.bill 1) 2000, .application 0 1 2000]]
  (cases ++ finish).map (start ++ ·)

end Payables

def main : IO Unit := do
  for actions in Payables.examples do
    IO.println (Lean.toJson (Payables.observations actions)).compress
