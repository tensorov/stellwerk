#[cfg(test)]
mod tests {
    use crate::measure::stats::*;

    #[test]
    fn contracted_power_table() {
        assert_eq!(required_pairs(0.05, 0.05).expect("valid"), 157);
        assert_eq!(required_pairs(0.20, 0.05).expect("valid"), 628);
        assert_eq!(required_pairs(1.0, 0.05).expect("valid"), 3136);
        assert!(required_pairs(0.0, 0.05).is_err());
    }

    #[test]
    fn preregistered_delta_is_012_against_the_005_reference() {
        assert_eq!(DELTA, 0.12);
        assert_eq!(required_pairs(0.05, DELTA).expect("valid"), 28);
        assert_eq!(required_pairs(0.20, DELTA).expect("valid"), 109);
        assert_eq!(required_pairs(1.0, DELTA).expect("valid"), 545);
    }

    #[test]
    fn normal_quantiles_match_standard_critical_values() {
        assert!((z_alpha(0.05).expect("z_alpha") - 1.959_964).abs() < 1e-4);
        assert!((z_power(0.8).expect("z_power") - 0.841_621).abs() < 1e-4);
        assert!(z_alpha(0.0).is_err());
        assert!(z_power(1.0).is_err());
    }

    #[test]
    fn n_66_is_not_enough_for_required_157() {
        let need = required_pairs(0.05, 0.05).expect("valid");
        assert!(need > 66);
    }

    #[test]
    fn wilson_bounds_are_sane() {
        let ci = wilson_interval(5, 10, 0.05).expect("ci");
        assert!(ci.low < 0.5 && ci.high > 0.5);
        let zero = wilson_interval(0, 30, 0.05).expect("ci");
        assert_eq!(zero.low, 0.0);
        assert!(zero.high > 0.0);
    }

    #[test]
    fn mcnemar_zero_and_large_effect() {
        assert_eq!(mcnemar_p(0, 0), 1.0);
        assert!(mcnemar_p(30, 2) < 0.05);
    }

    #[test]
    fn mcnemar_is_the_exact_two_sided_binomial_tail() {
        assert!((mcnemar_p(1, 9) - 22.0 / 1024.0).abs() < 1e-15);
        assert!((mcnemar_p(0, 24) - 2.0 * 0.5_f64.powi(24)).abs() < 1e-15);
        assert!((mcnemar_p(5, 5) - 1.0).abs() < 1e-15);
    }

    #[test]
    fn paired_interval_matches_newcombe_method_10_reference() {
        let ci = paired_difference_interval(38, 50, 44, 123, ALPHA).expect("paired ci");
        assert!(
            (ci.low - (-0.050_731_037_691_424_67)).abs() < 1e-7,
            "got {ci:?}"
        );
        assert!(
            (ci.high - 0.097_418_981_677_687_05).abs() < 1e-7,
            "got {ci:?}"
        );
        assert_eq!(
            paired_difference_interval(0, 0, 24, 6, ALPHA),
            Err(StatsError::UndefinedPairedInterval)
        );
    }

    #[test]
    fn token_time_uses_sixty_tokens_per_second() {
        let hours = projected_hours(216_000, TOKENS_PER_SECOND).expect("hours");
        assert!((hours - 1.0).abs() < 1e-12);
    }
}
