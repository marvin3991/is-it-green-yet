use iigy_core::polling::{
    ForbiddenBurstDetector, OfflineDetector, RequestPriority, RequestThrottle, SecondaryBackoff, ServerErrorDetector,
};
use iigy_test_support::ManualClock;
use serde_json::{Value, json};

use super::logic_samples::{compare, int, list, now, span, text, ticks};

#[test]
fn 節流退避與偵測的每一步相同() {
    let mut differences = Vec::new();
    for line in super::lines("polling_sequence") {
        if line["steps"].is_null() {
            let priority = RequestPriority::ALL
                .into_iter()
                .find(|priority| format!("{priority:?}") == text(&line["priority"]))
                .expect("priority");
            for pair in list(&line["aged"]) {
                let aged = format!("{:?}", RequestThrottle::aged(priority, span(&pair[0])));
                compare(&mut differences, pair, text(&line["priority"]), &pair[1], &json!(aged));
            }
            continue;
        }

        let time = ManualClock::new(now());
        let throttle = RequestThrottle::new(time.clone());
        let backoff = SecondaryBackoff::new(time.clone());
        let burst = ForbiddenBurstDetector::new(time.clone());
        let offline = OfflineDetector::new();
        let server = ServerErrorDetector::new();
        for (index, step) in list(&line["steps"]).iter().enumerate() {
            let (name, amount) = (text(&step[0]), int(&step[1]));
            let result = match name {
                "advance" => {
                    time.advance(span(&step[1]));
                    Value::Null
                }
                "send" => {
                    (0..amount).for_each(|_| throttle.record_sent());
                    Value::Null
                }
                "write" => {
                    throttle.record_mutative_sent();
                    Value::Null
                }
                "pause" => {
                    throttle.pause_for(span(&step[1]), &format!("原因 {index}"));
                    Value::Null
                }
                "clear" => {
                    throttle.clear_pause();
                    Value::Null
                }
                "limited" => json!(backoff.on_limited().ticks()),
                "forbidden" => json!(burst.record(amount)),
                "networkError" => json!(offline.on_network_error()),
                "serverError" => {
                    server.on_server_error();
                    Value::Null
                }
                "ok" => {
                    offline.on_success();
                    backoff.on_success();
                    server.on_other_response();
                    Value::Null
                }
                other => panic!("{other}"),
            };

            let actual = json!([
                name,
                amount,
                result,
                ticks(throttle.time_until_allowed()),
                ticks(throttle.time_until_mutative_allowed()),
                ticks(throttle.pause_remaining()),
                throttle.pause_reason(),
                throttle.is_paused(),
                backoff.level(),
                backoff.persistent(),
                offline.is_offline(),
                server.is_active(),
            ]);
            if *step != actual {
                compare(&mut differences, &line, &format!("第 {index} 步"), step, &actual);
                break;
            }
        }
    }
    super::assert_same("polling_sequence", &differences);
}
