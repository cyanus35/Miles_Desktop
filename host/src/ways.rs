//! macOS 인코더(VideoToolbox)를 쓰는 방식 고르기.
//!
//! 같은 설정이라도 인코더는 Mac 마다 다르게 움직인다. 요청하지 않은 키 프레임만 계속 만들거나(장마다 커서 화면이 느려진다),
//! 다음 그림을 받을 때까지 결과를 내놓지 않기도 한다. 그런 일이 이어지면 다음 방식으로 바꿔 보고, 잘 되는 방식을 찾으면 그대로 쓴다.
//! 시스템 호출이 없어 어디서나 시험할 수 있다.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Way {
    /// 그림을 모아 두지 말라고 한다 (MaxFrameDelayCount = 0)
    pub no_delay: bool,
    /// 지연이 적은 비트레이트 조절을 쓴다 (EnableLowLatencyRateControl)
    pub low_latency: bool,
    /// 프레임마다 마무리시킨다 (CompleteFrames)
    pub complete: bool,
}

/// 해 볼 순서. 마지막은 느리더라도 늘 그림이 나온 방식
pub const WAYS: [Way; 4] = [
    Way { no_delay: true, low_latency: false, complete: false },
    Way { no_delay: false, low_latency: false, complete: false },
    Way { no_delay: false, low_latency: true, complete: false },
    Way { no_delay: true, low_latency: false, complete: true },
];

/// 이만큼 제대로 만들었으면 잘 되는 방식이다
const PROVEN: u32 = 120;
/// 이만큼 이어지면 안 되는 방식이다
const MAX_EXTRA_KEYS: u32 = 4;
const MAX_FAULTS: u32 = 3;

/// 프레임 하나를 인코딩한 결과
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// 바뀐 부분만 담긴 프레임이 제때 나옴
    Good,
    /// 요청한 키 프레임이거나, 인코더가 한 장 건너뜀
    Neutral,
    /// 요청하지 않은 키 프레임
    ExtraKey,
    /// 결과가 제때 나오지 않음
    Late,
    Failed,
}

/// 지금 쓰는 방식과 그 성적. 연결이 바뀌어도 이어 간다
pub struct Picker {
    way: usize,
    /// 방식마다 제대로 만든 프레임 수
    good: [u32; WAYS.len()],
    /// 이어서 나온 요청하지 않은 키 프레임 / 늦거나 실패한 횟수
    extra_keys: u32,
    faults: u32,
    settled: bool,
}

impl Picker {
    pub const fn new() -> Picker {
        Picker { way: 0, good: [0; WAYS.len()], extra_keys: 0, faults: 0, settled: false }
    }

    pub fn way(&self) -> usize {
        self.way
    }

    /// 방식 `way` 로 만든 프레임의 결과를 적는다. 다른 방식으로 바꿨으면 그 이유를 돌려준다
    pub fn note(&mut self, way: usize, outcome: Outcome) -> Option<&'static str> {
        if self.settled || way != self.way {
            return None;
        }
        let why = match outcome {
            Outcome::Neutral => return None,
            Outcome::Good => {
                (self.extra_keys, self.faults) = (0, 0);
                self.good[way] += 1;
                self.settled = self.good[way] >= PROVEN;
                return None;
            }
            Outcome::ExtraKey => {
                self.extra_keys += 1;
                "요청하지 않은 키 프레임이 이어짐"
            }
            Outcome::Late => {
                self.faults += 1;
                "결과가 늦게 나옴"
            }
            Outcome::Failed => {
                self.faults += 1;
                "오류가 이어짐"
            }
        };
        if self.extra_keys < MAX_EXTRA_KEYS && self.faults < MAX_FAULTS {
            return None;
        }
        (self.extra_keys, self.faults) = (0, 0);
        self.way = if way + 1 < WAYS.len() {
            way + 1
        } else {
            // 모두 해 봤다: 그나마 나았던 방식으로 정한다 (모두 같으면 마지막 것)
            self.settled = true;
            (0..WAYS.len()).max_by_key(|&i| self.good[i]).unwrap_or(way)
        };
        (self.way != way).then_some(why)
    }
}

#[cfg(test)]
mod tests {
    use super::Outcome::*;
    use super::*;

    /// 결과를 차례로 적고, 방식이 바뀌면 멈춘다
    fn feed(p: &mut Picker, outcomes: &[Outcome]) -> bool {
        outcomes.iter().any(|&o| p.note(p.way, o).is_some())
    }

    #[test]
    fn a_working_way_is_kept() {
        let mut p = Picker::new();
        // 연결할 때의 키 프레임, 요청한 키 프레임, 가끔 늦은 것은 괜찮다
        assert!(!feed(&mut p, &[Neutral, Good, Neutral, Neutral, Neutral, Neutral, Neutral, Good, Late, Late, Good, ExtraKey, Good]));
        for _ in 0..PROVEN {
            assert!(!feed(&mut p, &[Late, Good]));
        }
        // 잘 되던 방식은 컴퓨터가 잠깐 바빠도 바꾸지 않는다
        assert!(!feed(&mut p, &[Late; 20]) && !feed(&mut p, &[ExtraKey; 20]) && !feed(&mut p, &[Failed; 20]));
        assert_eq!(p.way(), 0);
    }

    #[test]
    fn extra_key_frames_move_on() {
        let mut p = Picker::new();
        assert!(!feed(&mut p, &[Neutral, ExtraKey, ExtraKey, Neutral, ExtraKey]));
        assert!(feed(&mut p, &[ExtraKey]));
        assert_eq!(p.way(), 1);
        // 앞 방식으로 만든 프레임의 결과는 세지 않는다
        for _ in 0..10 {
            assert_eq!(p.note(0, ExtraKey), None);
        }
        assert!(!feed(&mut p, &[ExtraKey, ExtraKey, ExtraKey, Good, ExtraKey, ExtraKey, ExtraKey, Good]));
        assert_eq!(p.way(), 1);
    }

    #[test]
    fn late_or_failing_ways_move_on() {
        let mut p = Picker::new();
        assert!(feed(&mut p, &[Neutral, Late, Late, Late]));
        assert!(feed(&mut p, &[Failed, Late, Failed]));
        assert_eq!(p.way(), 2);
    }

    #[test]
    fn the_best_way_stays_when_none_is_right() {
        let mut p = Picker::new();
        feed(&mut p, &[ExtraKey; 4]);
        feed(&mut p, &[Good, Good, Late, Late, Late]);
        feed(&mut p, &[Good, Failed, Failed, Failed]);
        assert_eq!(p.way(), 3);
        assert!(feed(&mut p, &[ExtraKey; 4]));
        assert_eq!(p.way(), 1);
        assert!(!feed(&mut p, &[ExtraKey; 50])); // 더는 바꾸지 않는다

        // 모두 똑같이 안 되면 늘 그림이 나온 마지막 방식
        let mut p = Picker::new();
        for _ in 0..3 {
            assert!(feed(&mut p, &[ExtraKey; 4]));
        }
        assert!(!feed(&mut p, &[ExtraKey; 50]));
        assert_eq!(p.way(), 3);
        assert!(WAYS[p.way()].complete);
    }
}
