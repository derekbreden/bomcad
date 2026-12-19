import Std
import Lean.Data.Json

/- Each slot denotes one check identity. Balances are in minor units.
   A bill's share can be smaller than the check or the amount still owed. -/
namespace Checks

inductive Account
  | bank
  | bill (id : Nat)

structure Check where
  issued : Nat
  amount : Nat
  applied : Nat → Nat

def charge (c : Check) : Account → Int
  | .bank => c.amount
  | .bill id => c.applied id

inductive Status
  | unused
  | issued (c : Check)
  | cleared (c : Check)
  | voided (c : Check) (day : Nat) (reason : String)

inductive Action
  | issue (c : Check)
  | clear
  | unmatch
  | cancel (day : Nat) (reason : String)

structure Books where
  balance : Account → Int
  register : Nat → Status

def active (a : Account) : Status → Int
  | .issued c | .cleared c => charge c a
  | .unused | .voided .. => 0

def activeOn (day : Nat) (a : Account) : Status → Int
  | .issued c | .cleared c => if c.issued ≤ day then charge c a else 0
  | .voided c voidDay _ => if c.issued ≤ day ∧ day < voidDay then charge c a else 0
  | .unused => 0

def total (r : Nat → Status) (a : Account) : Nat → Int
  | 0 => 0
  | n + 1 => total r a n + active a (r n)

def totalOn (r : Nat → Status) (day : Nat) (a : Account) : Nat → Int
  | 0 => 0
  | n + 1 => totalOn r day a n + activeOn day a (r n)

/- As-of balance recovered from the current balance and the register history. -/
def balanceOn (s : Books) (day : Nat) (a : Account) (slots : Nat) : Int :=
  s.balance a + total s.register a slots - totalOn s.register day a slots

def fitsOn (slots bills : Nat) (s : Books) (c : Check) (day : Nat) : Prop :=
  ∀ b < bills, (c.applied b : Int) ≤ balanceOn s day (.bill b) slots

instance (slots bills : Nat) (s : Books) (c : Check) (day : Nat) :
    Decidable (fitsOn slots bills s c day) :=
  inferInstanceAs (Decidable (∀ b < bills, (c.applied b : Int) ≤ balanceOn s day (.bill b) slots))

def statusIssuedDate : Status → Option Nat
  | .unused => none
  | .issued p | .cleared p | .voided p .. => some p.issued

def fitsSlot (slots bills : Nat) (s : Books) (c : Check) (j : Nat) : Prop :=
  match statusIssuedDate (s.register j) with
  | some day => c.issued ≤ day → fitsOn slots bills s c day
  | none => True

instance (slots bills : Nat) (s : Books) (c : Check) (j : Nat) :
    Decidable (fitsSlot slots bills s c j) := by
  unfold fitsSlot
  cases statusIssuedDate (s.register j) <;> infer_instance

def fits (slots bills : Nat) (s : Books) (c : Check) : Prop :=
  0 < c.amount ∧
  (∀ b < bills, (c.applied b : Int) ≤ s.balance (.bill b)) ∧
  fitsOn slots bills s c c.issued ∧
  (∀ j < slots, fitsSlot slots bills s c j)

instance (slots bills : Nat) (s : Books) (c : Check) :
    Decidable (fits slots bills s c) := by
  unfold fits
  infer_instance

def save (s : Books) (i : Nat) (status : Status) (delta : Account → Int) : Books where
  register j := if j = i then status else s.register j
  balance a := s.balance a + delta a

def post (slots bills : Nat) (s : Books) (i : Nat) (act : Action) : Books :=
  match s.register i, act with
  | .unused, .issue c =>
    if fits slots bills s c then save s i (.issued c) (fun a => -charge c a) else s
  | .issued c, .clear => save s i (.cleared c) (fun _ => 0)
  | .cleared c, .unmatch => save s i (.issued c) (fun _ => 0)
  | .issued c, .cancel day why =>
    if c.issued ≤ day ∧ why ≠ "" then save s i (.voided c day why) (charge c) else s
  | _, _ => s

theorem void_restores (slots bills : Nat) (s : Books) (i : Nat) (c : Check) (day : Nat) (why : String)
    (issued : s.register i = .issued c) (valid : c.issued ≤ day ∧ why ≠ "") :
    let r := post slots bills s i (.cancel day why)
    r.register i = .voided c day why ∧
    (∀ a, r.balance a = s.balance a + charge c a) ∧
    (∀ j, j ≠ i → r.register j = s.register j) := by
  simp [post, issued, valid, save]
  intros
  simp_all

theorem once_voided (slots bills : Nat) (s : Books) (i : Nat) (c : Check) (day : Nat) (why : String)
    (done : s.register i = .voided c day why) (next : Action) :
    post slots bills s i next = s := by
  cases next <;> simp [post, done]

theorem cleared_is_locked (slots bills : Nat) (s : Books) (i : Nat) (c : Check) (day : Nat) (why : String)
    (cleared : s.register i = .cleared c) : post slots bills s i (.cancel day why) = s := by
  simp [post, cleared]

theorem void_before_issue_rejected (slots bills : Nat) (s : Books) (i : Nat) (c : Check)
    (day : Nat) (why : String) (issued : s.register i = .issued c) (early : day < c.issued) :
    post slots bills s i (.cancel day why) = s := by
  simp [post, issued, Nat.not_le.mpr early]

/- A committed action changes the balance by the opposite of the change
   in active checks. This is checked independently for every account. -/
theorem local_balance (slots bills : Nat) (s : Books) (i : Nat) (act : Action) (a : Account) :
    let r := post slots bills s i act
    r.balance a + active a (r.register i) = s.balance a + active a (s.register i) ∧
    ∀ j, j ≠ i → r.register j = s.register j := by
  cases h : s.register i <;> cases act <;> simp [post, h, save, active]
  all_goals try split
  all_goals simp_all <;> first | omega | (intros; simp_all)

theorem one_slot (r t : Nat → Status) (a : Account) (i n : Nat)
    (bound : i < n) (same : ∀ j, j ≠ i → t j = r j) :
    total t a n + active a (r i) = total r a n + active a (t i) := by
  induction n with
  | zero => omega
  | succ n ih =>
    simp only [total]
    by_cases hi : i = n
    · subst i
      have eq : ∀ k, k ≤ n → total t a k = total r a k := by
        intro k
        induction k with
        | zero => simp [total]
        | succ k hk =>
          intro le
          rw [total, total, hk (by omega), same k (by omega)]
      rw [eq n (by omega)]
      omega
    · rw [same n (by omega)]
      specialize ih (by omega)
      omega

theorem one_slot_on (r t : Nat → Status) (day : Nat) (a : Account) (i n : Nat)
    (bound : i < n) (same : ∀ j, j ≠ i → t j = r j) :
    totalOn t day a n + activeOn day a (r i) = totalOn r day a n + activeOn day a (t i) := by
  induction n with
  | zero => omega
  | succ n ih =>
    simp only [totalOn]
    by_cases hi : i = n
    · subst i
      have eq : ∀ k, k ≤ n → totalOn t day a k = totalOn r day a k := by
        intro k
        induction k with
        | zero => simp [totalOn]
        | succ k hk =>
          intro le
          rw [totalOn, totalOn, hk (by omega), same k (by omega)]
      rw [eq n (by omega)]
      omega
    · rw [same n (by omega)]
      specialize ih (by omega)
      omega

theorem total_unused (r : Nat → Status) (a : Account) (n : Nat)
    (empty : ∀ j < n, r j = .unused) : total r a n = 0 := by
  induction n with
  | zero => rfl
  | succ n ih =>
    rw [total, ih (fun j hj => empty j (by omega)), empty n (by omega)]
    rfl

theorem totalOn_unused (r : Nat → Status) (day : Nat) (a : Account) (n : Nat)
    (empty : ∀ j < n, r j = .unused) : totalOn r day a n = 0 := by
  induction n with
  | zero => rfl
  | succ n ih =>
    rw [totalOn, ih (fun j hj => empty j (by omega)), empty n (by omega)]
    rfl

/- Issuing a backdated replacement check while a voided check was still live
   on that bill is rejected when the bill had no remaining room on that date. -/
theorem backdated_replacement_rejected (slots bills : Nat) (s : Books)
    (i j b : Nat) (hi : i < slots) (hb : b < bills) (hneq : j ≠ i)
    (empty : ∀ k < slots, s.register k = .unused) (hjs : s.register j = .unused)
    (c c2 : Check) (voidDay : Nat) (why : String)
    (hfull : (c.applied b : Int) = s.balance (.bill b))
    (hfits : fits slots bills s c)
    (hvalid : c.issued ≤ voidDay ∧ why ≠ "")
    (hoverlap : c.issued ≤ c2.issued ∧ c2.issued < voidDay)
    (hpos : 0 < c2.applied b) :
    let s1 := post slots bills s i (.issue c)
    let s2 := post slots bills s1 i (.cancel voidDay why)
    post slots bills s2 j (.issue c2) = s2 := by
  intro s1 s2
  have hri : s.register i = .unused := empty i hi
  have hs1 : s1 = save s i (.issued c) (fun a => -charge c a) := by
    simp [s1, post, hri, hfits]
  have hs1i : s1.register i = .issued c := by simp [hs1, save]
  have hs2 : s2 = save s1 i (.voided c voidDay why) (charge c) := by
    simp [s2, post, hs1i, hvalid]
  have hs2j : s2.register j = .unused := by
    simp [hs2, hs1, save, hneq, hjs]
  have hs2bal : s2.balance (.bill b) = s.balance (.bill b) := by
    simp [hs2, hs1, save]
    omega
  have hsame : ∀ k, k ≠ i → s2.register k = s.register k := by
    intro k hk
    simp [hs2, hs1, save, hk]
  have htot : total s2.register (.bill b) slots = 0 := by
    have h1 := one_slot s.register s2.register (.bill b) i slots hi hsame
    have h0 := total_unused s.register (.bill b) slots empty
    have hs2i : s2.register i = .voided c voidDay why := by simp [hs2, save]
    simp [h0, hri, hs2i, active] at h1
    omega
  have htotOn : totalOn s2.register c2.issued (.bill b) slots = c.applied b := by
    have h1 := one_slot_on s.register s2.register c2.issued (.bill b) i slots hi hsame
    have h0 := totalOn_unused s.register c2.issued (.bill b) slots empty
    have hs2i : s2.register i = .voided c voidDay why := by simp [hs2, save]
    simp [h0, hri, hs2i, activeOn, hoverlap, charge] at h1
    omega
  have hnotfits : ¬ fits slots bills s2 c2 := by
    intro hf
    have hday := hf.2.2.1 b hb
    unfold balanceOn at hday
    rw [hs2bal, htot, htotOn] at hday
    omega
  simp [post, hs2j, hnotfits]

structure Request (n : Nat) where
  slot : Fin n
  action : Action
  committed : Bool

/- The storage assumption is one outcome for the whole transaction.
   A failed transaction leaves the last durable state intact. -/
def step (bills : Nat) (s : Books) (r : Request n) : Books :=
  if r.committed then post n bills s r.slot.val r.action else s

def accounted (s : Books) (a : Account) (n : Nat) : Int :=
  s.balance a + total s.register a n

theorem replay (bills : Nat) (history : List (Request n)) (initial : Books) (a : Account) :
    accounted (history.foldl (step bills) initial) a n = accounted initial a n := by
  induction history generalizing initial with
  | nil => rfl
  | cons r rest ih =>
    rw [List.foldl_cons, ih]
    unfold step
    split
    · obtain ⟨balance, same⟩ := local_balance n bills initial r.slot.val r.action a
      have eq := one_slot _ _ a _ n r.slot.isLt same
      unfold accounted
      omega
    · rfl

/- Executable examples for the Books check lifecycle comparison.
   Slot indices identify checks; bills 0 and 1 start at $1,200.00 and $800.00,
   and bank starts at $50,000.00 (all amounts in cents). -/
inductive StepAction
  | issue (day bill0 bill1 : Nat)
  | clear
  | unmatch
  | cancel (day : Nat) (reason : String)
  deriving Lean.ToJson

def toCheck (day bill0 bill1 : Nat) : Check where
  issued := day
  amount := bill0 + bill1
  applied
    | 0 => bill0
    | 1 => bill1
    | _ => 0

def toAction : StepAction → Action
  | .issue day b0 b1 => .issue (toCheck day b0 b1)
  | .clear => .clear
  | .unmatch => .unmatch
  | .cancel day why => .cancel day why

def statusName : Status → String
  | .unused => "unused"
  | .issued _ => "issued"
  | .cleared _ => "cleared"
  | .voided .. => "voided"

def classifyOutcome (slots bills : Nat) (s : Books) (slot : Nat) (act : Action) : String :=
  match s.register slot, act with
  | .unused, .issue c => if fits slots bills s c then "accepted" else "rejected"
  | .issued _, .clear => "accepted"
  | .cleared _, .unmatch => "accepted"
  | .issued c, .cancel day why => if c.issued ≤ day ∧ why ≠ "" then "accepted" else "rejected"
  | .voided _ vday vwhy, .cancel day why =>
    if day = vday ∧ why = vwhy then "repeat" else "rejected"
  | _, _ => "rejected"

structure Observation where
  slot : Nat
  action : StepAction
  outcome : String
  statuses : List String
  bank : Int
  bills : List Int
  deriving Lean.ToJson

def initialBooks : Books where
  balance
    | .bank => 5000000
    | .bill 0 => 120000
    | .bill 1 => 80000
    | .bill _ => 0
  register _ := .unused

def runScenario (steps : List (Nat × StepAction)) : List Observation := Id.run do
  let slots := 3
  let bills := 2
  let mut s := initialBooks
  let mut rows := []
  for (slot, act) in steps do
    let a := toAction act
    let outcome := classifyOutcome slots bills s slot a
    s := post slots bills s slot a
    let statuses := (List.range slots).map fun k => statusName (s.register k)
    let billBalances := [s.balance (.bill 0), s.balance (.bill 1)]
    rows := {
      slot, action := act, outcome, statuses,
      bank := s.balance .bank, bills := billBalances
    } :: rows
  return rows.reverse

def scenarios : List (List (Nat × StepAction)) := [
  -- Issue, clear, void blocked while cleared, unmatch, void, idempotent repeat,
  -- different date/reason rejected, clear after void rejected.
  [(0, .issue 2 120000 80000),
   (0, .clear),
   (0, .cancel 3 "Lost"),
   (0, .unmatch),
   (0, .cancel 4 "Lost"),
   (0, .cancel 4 "Lost"),
   (0, .cancel 5 "Lost"),
   (0, .cancel 4 "Damaged"),
   (0, .clear)],
  -- Partial payments across two checks; voiding first restores only its shares.
  [(0, .issue 2 20001 49999),
   (1, .issue 2 30000 0),
   (0, .cancel 4 "Wrong payee"),
   (1, .cancel 5 "Duplicate")],
  -- Backdated replacement overlap before void date rejected; on void date accepted.
  [(0, .issue 2 120000 80000),
   (0, .cancel 1 "Too early"),
   (0, .cancel 10 "Lost in mail"),
   (1, .issue 4 120000 80000),
   (1, .issue 9 120000 80000),
   (1, .issue 10 120000 80000),
   (1, .clear),
   (1, .cancel 11 "Cleared lock")],
  -- Over-limit issue and empty void reason rejected; multi-check clear/void/replay.
  [(0, .issue 5 50000 50000),
   (0, .cancel 4 "Before issue"),
   (0, .cancel 5 ""),
   (1, .issue 6 80000 0),
   (1, .issue 6 70000 30000),
   (0, .clear),
   (1, .cancel 7 "Void second"),
   (0, .unmatch),
   (0, .cancel 8 "Void first"),
   (0, .cancel 8 "Void first")],
  -- Replacement dated before original issue overlaps later active window and is rejected.
  [(0, .issue 5 120000 80000),
   (0, .cancel 10 "Stale"),
   (1, .issue 3 120000 80000),
   (1, .issue 10 120000 80000)]
]

end Checks

def main : IO Unit := do
  for steps in Checks.scenarios do
    IO.println (Lean.toJson (Checks.runScenario steps)).compress
