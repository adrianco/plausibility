import PlausibilitySpec.Proofs.Accounting
import PlausibilitySpec.Proofs.Hazards
import PlausibilitySpec.Proofs.FlagSoundness
import PlausibilitySpec.Proofs.Determinism
import PlausibilitySpec.Proofs.Arith
/-! Axiom audit: none of the main theorems depends on `sorryAx`. -/
open Plausibility
#print axioms accounting
#print axioms held_bounded
#print axioms satAdd_toInt
#print axioms satSub_toInt
#print axioms accounting_after_flush
#print axioms fail_open
#print axioms retire_ok
#print axioms observe_ok
#print axioms determinism
#print axioms missing_iff
#print axioms overflow_iff
#print axioms corrupt_iff
#print axioms outOfOrder_iff
#print axioms tooRapid_iff
#print axioms infrequent_iff
#print axioms delayed_iff
#print axioms checkFields_pre
#print axioms windowCount_pre
#print axioms no_hidden_hazards
#print axioms summary_exact
#print axioms ladder_accounts
