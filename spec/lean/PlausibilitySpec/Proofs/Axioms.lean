import PlausibilitySpec.Proofs.Accounting
import PlausibilitySpec.Proofs.Hazards
import PlausibilitySpec.Proofs.FlagSoundness
import PlausibilitySpec.Proofs.Determinism
import PlausibilitySpec.Proofs.Arith
import PlausibilitySpec.Proofs.Revision6
import PlausibilitySpec.Proofs.Staleness
import PlausibilitySpec.Proofs.Bounds
import PlausibilitySpec.Proofs.Members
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
#print axioms flush_ok
#print axioms tick_ok
#print axioms runEvents_cons
#print axioms processSeries_flags
#print axioms mkFlags_only_hot
-- revision 6 (Proofs/Revision6.lean)
#print axioms resolve_series
#print axioms resolve_class
#print axioms resolve_default
#print axioms observeSeries_resolved
#print axioms epoch_change_no_overflow
#print axioms counter_decrease_overflow
#print axioms epoch_change_seq_not_ooo
#print axioms old_epoch_ooo
#print axioms old_epoch_no_overflow
#print axioms epoch_change_resets
#print axioms retire_unknown
#print axioms retire_table
#print axioms retire_out
#print axioms observe_fresh
#print axioms retire_then_fresh
#print axioms retire_frees
-- open property 1, staleness firing order (Proofs/Staleness.lean)
#print axioms collectDue_spec
#print axioms refDue_spec
#print axioms fireStaleness_index
#print axioms fireStaleness_reachable
#print axioms index_inv_reachable
#print axioms staleness_index_eq_ref
#print axioms retire_no_stale
#print axioms retire_no_stale_reachable
-- open properties 7, 8, 6 (Proofs/Bounds.lean)
#print axioms observe_size
#print axioms retire_size_live
#print axioms series_bounded
#print axioms series_bounded_fixed
#print axioms step_config
#print axioms config_valid_reachable
#print axioms held_zero_reachable
-- open property 2, member conservation (Proofs/Members.lean)
#print axioms processSeries_m
#print axioms member_conservation
#print axioms members_after_flush
-- open property 3, arithmetic helpers (Proofs/Arith.lean)
#print axioms satMul_toInt
#print axioms ewma3_toInt
#print axioms floorTo_toInt
#print axioms lagMs_eq
-- revision 7, template clusters (Accounting.lean, Revision6.lean)
#print axioms accounting_raw
#print axioms received_eq_raw
#print axioms step_fst
#print axioms clusterRetire_table
#print axioms observe_member_retired
