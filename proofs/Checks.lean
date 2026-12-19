import Std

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

def save (s : Books) (i : Nat) (status : Status) (delta : Account → Int) : Books where
  register j := if j = i then status else s.register j
  balance a := s.balance a + delta a

def post (s : Books) (i : Nat) (act : Action) : Books :=
  match s.register i, act with
  | .unused, .issue c => save s i (.issued c) (fun a => -charge c a)
  | .issued c, .clear => save s i (.cleared c) (fun _ => 0)
  | .cleared c, .unmatch => save s i (.issued c) (fun _ => 0)
  | .issued c, .cancel day why =>
    if c.issued ≤ day ∧ why ≠ "" then save s i (.voided c day why) (charge c) else s
  | _, _ => s

theorem void_restores (s : Books) (i : Nat) (c : Check) (day : Nat) (why : String)
    (issued : s.register i = .issued c) (valid : c.issued ≤ day ∧ why ≠ "") :
    let r := post s i (.cancel day why)
    r.register i = .voided c day why ∧
    (∀ a, r.balance a = s.balance a + charge c a) ∧
    (∀ j, j ≠ i → r.register j = s.register j) := by
  simp [post, issued, valid, save]
  intros
  simp_all

theorem once_voided (s : Books) (i : Nat) (c : Check) (day : Nat) (why : String)
    (done : s.register i = .voided c day why) (next : Action) :
    post s i next = s := by
  cases next <;> simp [post, done]

theorem cleared_is_locked (s : Books) (i : Nat) (c : Check) (day : Nat) (why : String)
    (cleared : s.register i = .cleared c) : post s i (.cancel day why) = s := by
  simp [post, cleared]

/- A committed action changes the balance by the opposite of the change
   in active checks. This is checked independently for every account. -/
theorem local_balance (s : Books) (i : Nat) (act : Action) (a : Account) :
    let r := post s i act
    r.balance a + active a (r.register i) = s.balance a + active a (s.register i) ∧
    ∀ j, j ≠ i → r.register j = s.register j := by
  cases h : s.register i <;> cases act <;> simp [post, h, save, active]
  all_goals try split
  all_goals simp_all <;> first | omega | (intros; simp_all)

def total (r : Nat → Status) (a : Account) : Nat → Int
  | 0 => 0
  | n + 1 => total r a n + active a (r n)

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

structure Request (n : Nat) where
  slot : Fin n
  action : Action
  committed : Bool

/- The storage assumption is one outcome for the whole transaction.
   A failed transaction leaves the last durable state intact. -/
def step (s : Books) (r : Request n) : Books :=
  if r.committed then post s r.slot.val r.action else s

def accounted (s : Books) (a : Account) (n : Nat) : Int :=
  s.balance a + total s.register a n

theorem replay (history : List (Request n)) (initial : Books) (a : Account) :
    accounted (history.foldl step initial) a n = accounted initial a n := by
  induction history generalizing initial with
  | nil => rfl
  | cons r rest ih =>
    rw [List.foldl_cons, ih]
    unfold step
    split
    · obtain ⟨balance, same⟩ := local_balance initial r.slot.val r.action a
      have eq := one_slot _ _ a _ n r.slot.isLt same
      unfold accounted
      omega
    · rfl

end Checks
