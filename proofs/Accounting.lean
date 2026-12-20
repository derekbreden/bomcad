import Std
import Lean.Data.Json

/- One currency. Days are posting dates, independent of arrival order.
   The signs follow the balances a shop reads on a statement. -/
namespace Accounting

structure Report where
  bank : Int := 0
  pending : Int := 0
  invoice : Int := 0
  credit : Int := 0
  bill : Int := 0
  income : Int := 0
  deferred : Int := 0
  deriving Lean.ToJson, DecidableEq

def Report.add (x y : Report) : Report :=
  ⟨x.bank + y.bank, x.pending + y.pending, x.invoice + y.invoice,
   x.credit + y.credit, x.bill + y.bill, x.income + y.income, x.deferred + y.deferred⟩

def balanced (r : Report) : Prop :=
  r.bank + r.pending + r.invoice - r.credit - r.bill - r.deferred = r.income

inductive Kind
  | bill | pay | invoice | receipt | check | deposit | memo | apply | refund
  | advance | useAdvance | earn
  deriving DecidableEq

def change (n : Int) : Kind → Report
  | .bill => { bill := n, income := -n }
  | .pay => { bill := -n, bank := -n }
  | .invoice => { invoice := n, income := n }
  | .receipt => { invoice := -n, bank := n }
  | .check => { invoice := -n, pending := n }
  | .deposit => { pending := -n, bank := n }
  | .memo => { credit := n, income := -n }
  | .apply => { invoice := -n, credit := -n }
  | .refund => { credit := -n, bank := -n }
  | .advance => { bank := n, deferred := n }
  | .useAdvance => { invoice := -n, deferred := -n }
  | .earn => { income := n, deferred := -n }

structure Posting where
  day : Nat
  kind : Kind
  amount : Int

def report (day : Nat) : List Posting → Report
  | [] => {}
  | p :: rest =>
    let prior := report day rest
    if p.day ≤ day then prior.add (change p.amount p.kind) else prior

theorem statements_agree (day : Nat) (j : List Posting) : balanced (report day j) := by
  induction j with
  | nil => simp [report, balanced]
  | cons p rest ih =>
    simp only [report]
    split
    · cases p.kind <;> simp [balanced, Report.add, change] at * <;> omega
    · exact ih

theorem apply_preserves_net (r : Report) (n : Int) :
    let t := r.add (change n .apply)
    t.invoice - t.credit = r.invoice - r.credit ∧ t.bank = r.bank ∧ t.income = r.income := by
  simp [Report.add, change]
  omega

theorem deposit_once (r : Report) (n : Nat) (fits : n ≤ r.pending) :
    let t := r.add (change n .deposit)
    0 ≤ t.pending ∧ t.bank = r.bank + n ∧ t.pending + t.bank = r.pending + r.bank := by
  simp [Report.add, change]
  omega

def useDeposit (r : Report) (n : Nat) (againstInvoice : Bool) :=
  if n ≤ r.deferred ∧ (againstInvoice = true → n ≤ r.invoice) then
    r.add (change n (if againstInvoice then .useAdvance else .earn))
  else r

theorem advance_once (r : Report) (n : Nat) (all : r.deferred = n)
    (due : n ≤ r.invoice) (first second : Bool) (m : Nat) :
    let t := useDeposit r n first
    t.deferred = 0 ∧ t.bank = r.bank ∧ useDeposit t m second = t := by
  have h : (useDeposit r n first).deferred = 0 ∧ (useDeposit r n first).bank = r.bank := by
    cases first <;> simp [useDeposit, all, due, change, Report.add] <;> omega
  refine ⟨h.1, h.2, ?_⟩
  generalize ht : useDeposit r n first = t at *
  unfold useDeposit
  split
  · have : m = 0 := by omega
    cases second <;> simp [this, Report.add, change]
  · rfl

def reversal (p : Posting) (day : Nat) : Posting := ⟨day, p.kind, -p.amount⟩

theorem correct_date (p : Posting) (void cutoff : Nat) (j : List Posting)
    (ordered : p.day ≤ void) :
    report cutoff (reversal p void :: p :: j) =
      if cutoff < void then report cutoff (p :: j) else report cutoff j := by
  by_cases early : cutoff < void
  · simp [report, reversal, early, Nat.not_le.mpr early]
  · have later : void ≤ cutoff := by omega
    have first : p.day ≤ cutoff := by omega
    cases h : report cutoff j
    cases pk : p.kind <;> simp [report, reversal, later, first, early, Report.add, change, h, pk] <;> omega

def save (through : Nat) (j : List Posting) (p : Posting) : List Posting :=
  if through < p.day then p :: j else j

theorem closed_statement (through cutoff : Nat) (locked : cutoff ≤ through)
    (j changes : List Posting) :
    report cutoff (changes.foldl (save through) j) = report cutoff j := by
  induction changes generalizing j with
  | nil => rfl
  | cons p rest ih =>
    rw [List.foldl_cons, ih]
    unfold save
    split
    · simp [report, show ¬p.day ≤ cutoff by omega]
    · rfl

/- A replacement must fit even during the interval when the first
   payment was still live. The face amount is the original payment. -/
theorem replacement_overlap (amount : Nat) (positive : 0 < amount)
    (issued replacement void : Nat) (first : issued ≤ replacement) (early : replacement < void) :
    let p : Posting := ⟨issued, .pay, amount⟩
    let j := [⟨replacement, .pay, amount⟩, reversal p void, p, ⟨issued, .bill, amount⟩]
    (report replacement j).bill < 0 ∧ (report void j).bill = 0 := by
  simp [report, reversal, change, Report.add, first, Nat.le_of_lt early, Nat.not_le.mpr early,
    show issued ≤ void by omega]
  omega

structure Match where
  line : Nat
  journal : Nat
  statement : Int
  posted : Int

def separate (x y : Match) : Prop := x.line ≠ y.line ∧ x.journal ≠ y.journal

def matchLine (ms : List Match) (x : Match) : List Match :=
  if x.statement = x.posted ∧ (∀ y ∈ ms, x.line ≠ y.line ∧ x.journal ≠ y.journal)
  then x :: ms else ms

theorem one_to_one (items : List Match) :
    let ms := items.foldl matchLine []
    ms.Pairwise separate ∧ (∀ x ∈ ms, x.statement = x.posted) := by
  suffices ∀ start, start.Pairwise separate → (∀ x ∈ start, x.statement = x.posted) →
      (items.foldl matchLine start).Pairwise separate ∧
      (∀ x ∈ items.foldl matchLine start, x.statement = x.posted) from
    this [] (by simp) (by simp)
  induction items with
  | nil => exact fun _ h k => ⟨h,k⟩
  | cons x rest ih =>
    intro start h k
    rw [List.foldl_cons]
    apply ih <;> unfold matchLine <;> split <;> simp_all [separate]

/- Split and batch matching: one statement line matched to one or more distinct
   parts (receipt entries in a batch deposit, or split category legs). -/
structure SplitPart where
  id : Nat
  amount : Int
  deriving DecidableEq

structure BatchMatch where
  line : Nat
  statement : Int
  parts : List SplitPart
  deriving DecidableEq

def sumParts : List SplitPart → Int
  | [] => 0
  | p :: rest => p.amount + sumParts rest

def partIds (b : BatchMatch) : List Nat :=
  b.parts.map (·.id)

def batchDisjoint (x y : BatchMatch) : Prop :=
  x.line ≠ y.line ∧ ∀ id ∈ partIds x, id ∉ partIds y

instance (x y : BatchMatch) : Decidable (batchDisjoint x y) := by
  unfold batchDisjoint
  infer_instance

def validBatch (b : BatchMatch) : Prop :=
  b.parts ≠ [] ∧ (partIds b).Nodup ∧ sumParts b.parts = b.statement

instance (b : BatchMatch) : Decidable (validBatch b) := by
  unfold validBatch
  infer_instance

def matchBatch (bs : List BatchMatch) (x : BatchMatch) : List BatchMatch :=
  if validBatch x ∧ (∀ y ∈ bs, batchDisjoint x y) then x :: bs else bs

def totalStatements : List BatchMatch → Int
  | [] => 0
  | b :: rest => b.statement + totalStatements rest

def totalMatchedParts : List BatchMatch → Int
  | [] => 0
  | b :: rest => sumParts b.parts + totalMatchedParts rest

theorem batch_nodup_parts (bs : List BatchMatch)
    (hpair : bs.Pairwise batchDisjoint) (hvalid : ∀ b ∈ bs, validBatch b) :
    (bs.flatMap partIds).Nodup := by
  induction bs with
  | nil => simp
  | cons x rest ih =>
    rw [List.flatMap_cons, List.nodup_append]
    have hx := hvalid x (by simp)
    have hrestValid : ∀ b ∈ rest, validBatch b := fun b hb => hvalid b (by simp [hb])
    obtain ⟨hdisj, hrestPair⟩ := List.pairwise_cons.mp hpair
    refine ⟨hx.2.1, ih hrestPair hrestValid, ?_⟩
    intro a ha b hb hab
    subst hab
    rw [List.mem_flatMap] at hb
    obtain ⟨y, hy, hay⟩ := hb
    exact (hdisj y hy).2 a ha hay

theorem batch_nodup_lines (bs : List BatchMatch) (hpair : bs.Pairwise batchDisjoint) :
    (bs.map (·.line)).Nodup := by
  induction bs with
  | nil => simp
  | cons x rest ih =>
    obtain ⟨hdisj, hrestPair⟩ := List.pairwise_cons.mp hpair
    rw [List.map_cons, List.nodup_cons]
    refine ⟨?_, ih hrestPair⟩
    intro hmem
    rw [List.mem_map] at hmem
    obtain ⟨y, hy, hline⟩ := hmem
    exact (hdisj y hy).1 hline.symm

theorem batch_totals_equal (bs : List BatchMatch) (hvalid : ∀ b ∈ bs, validBatch b) :
    totalStatements bs = totalMatchedParts bs := by
  induction bs with
  | nil => rfl
  | cons x rest ih =>
    have hx := (hvalid x (by simp)).2.2
    have hrest := ih (fun b hb => hvalid b (by simp [hb]))
    simp only [totalStatements, totalMatchedParts]
    omega

theorem batch_match_conserves (items : List BatchMatch) :
    let bs := items.foldl matchBatch []
    bs.Pairwise batchDisjoint ∧
    (∀ b ∈ bs, validBatch b) ∧
    (bs.flatMap partIds).Nodup ∧
    (bs.map (·.line)).Nodup ∧
    totalStatements bs = totalMatchedParts bs := by
  have core : ∀ start, start.Pairwise batchDisjoint → (∀ b ∈ start, validBatch b) →
      (items.foldl matchBatch start).Pairwise batchDisjoint ∧
      (∀ b ∈ items.foldl matchBatch start, validBatch b) := by
    induction items with
    | nil => exact fun _ hp hv => ⟨hp, hv⟩
    | cons x rest ih =>
      intro start hp hv
      rw [List.foldl_cons]
      apply ih <;> unfold matchBatch <;> split <;> simp_all
  obtain ⟨hp, hv⟩ := core [] (by simp) (by simp)
  exact ⟨hp, hv, batch_nodup_parts _ hp hv, batch_nodup_lines _ hp, batch_totals_equal _ hv⟩

theorem duplicate_part_rejected (bs : List BatchMatch) (b x : BatchMatch) (id : Nat)
    (hb : b ∈ bs) (hin1 : id ∈ partIds b) (hin2 : id ∈ partIds x) :
    matchBatch bs x = bs := by
  unfold matchBatch
  split
  · rename_i h
    exfalso
    exact (h.2 b hb).2 id hin2 hin1
  · rfl

theorem unbalanced_split_rejected (bs : List BatchMatch) (x : BatchMatch)
    (h : sumParts x.parts ≠ x.statement) :
    matchBatch bs x = bs := by
  unfold matchBatch
  split
  · rename_i hok
    exact absurd hok.1.2.2 h
  · rfl

theorem single_match_embeds (x : Match) (h : x.statement = x.posted) :
    validBatch ⟨x.line, x.statement, [⟨x.journal, x.posted⟩]⟩ := by
  simp [validBatch, partIds, sumParts, h]

def exampleJournal : List Posting :=
  let payment : Posting := ⟨30, .pay, 6000⟩
  let receipt : Posting := ⟨31, .receipt, 5000⟩
  let use : Posting := ⟨5, .useAdvance, 6000⟩
  [⟨1, .bill, 10000⟩, ⟨1, .invoice, 10000⟩, ⟨4, .advance, 6000⟩,
   use, reversal use 8, ⟨9, .earn, 6000⟩, ⟨10, .memo, 3000⟩, ⟨11, .apply, 2500⟩,
   ⟨10, .memo, 1000⟩, ⟨10, .refund, 1000⟩, payment, receipt,
   reversal receipt 32, reversal payment 33, ⟨34, .pay, 10000⟩,
   ⟨35, .check, 7500⟩, ⟨36, .deposit, 7500⟩]

structure BatchObservation where
  line : Nat
  statement : Int
  partIds : List Nat
  partAmounts : List Int
  accepted : Bool
  totalStatements : Int
  totalMatchedParts : Int
  deriving Lean.ToJson

def batchScenario : List BatchObservation := Id.run do
  let attempts : List BatchMatch := [
    ⟨0, 7000, [⟨0, 3000⟩, ⟨1, 4500⟩]⟩,
    ⟨1, 7500, [⟨0, 3000⟩, ⟨1, 4500⟩]⟩,
    ⟨2, 5500, [⟨0, 3000⟩, ⟨2, 2500⟩]⟩,
    ⟨1, 7500, [⟨2, 2500⟩, ⟨3, 5000⟩]⟩,
    ⟨3, 7500, [⟨2, 2500⟩, ⟨3, 5000⟩]⟩
  ]
  let mut bs : List BatchMatch := []
  let mut rows := []
  for x in attempts do
    let next := matchBatch bs x
    let accepted := next.length != bs.length
    bs := next
    rows := {
      line := x.line,
      statement := x.statement,
      partIds := x.parts.map (·.id),
      partAmounts := x.parts.map (·.amount),
      accepted,
      totalStatements := totalStatements bs,
      totalMatchedParts := totalMatchedParts bs
    } :: rows
  return rows.reverse

end Accounting

def main : IO Unit :=
  IO.println (Lean.Json.mkObj [
    ("reports", Lean.toJson ((List.range 37).map fun day =>
      Accounting.report day Accounting.exampleJournal)),
    ("batches", Lean.toJson Accounting.batchScenario)
  ]).compress
