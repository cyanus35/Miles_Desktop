//! 보낼 그림의 크기 정하기.

/// 설정의 `downscale`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Downscale {
    Auto,
    Off,
    Half,
}

/// 화면을 어떻게 보낼지 (캡처를 시작할 때 넘긴다)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Want {
    pub fps: u32,
    pub downscale: Downscale,
    /// 접속한 기기의 화면 크기. (0, 0) = 모름
    pub screen: (u16, u16),
}

impl Want {
    /// 이 크기의 화면을 보낼 때의 그림 크기 (늘 짝수).
    /// `any` = 캡처가 아무 크기로나 줄여 줄 수 있는지. 아니면 그대로이거나 절반이다
    pub fn frame(&self, (w, h): (u32, u32), any: bool) -> (u32, u32) {
        let full = (w & !1, h & !1);
        let half = ((w / 2) & !1, (h / 2) & !1);
        let (size, long, short) = match self.downscale {
            Downscale::Half => return half,
            // 인코더가 다룰 수 있는 크기까지는 그대로
            Downscale::Off => (full, 3840, 2160),
            Downscale::Auto => (if any { shrink_to(full, self.screen) } else { full }, 3200, 2160),
        };
        // 세로로 돌린 모니터도 같은 기준으로 (긴 쪽, 짧은 쪽)
        if size.0.max(size.1) <= long && size.0.min(size.1) <= short {
            size
        } else {
            half
        }
    }
}

/// 기기의 화면에 꽉 차는 크기로 줄인다: 그보다 많은 픽셀은 보내도 보이지 않는다.
/// 거의 줄지 않을 때는 그대로 둔다 (글자만 흐려진다)
fn shrink_to((w, h): (u32, u32), screen: (u16, u16)) -> (u32, u32) {
    let (sw, sh) = (screen.0 as u32, screen.1 as u32);
    let ratio = (sw as f64 / w as f64).min(sh as f64 / h as f64);
    if ratio == 0.0 || ratio > 0.95 {
        return (w, h);
    }
    let side = |len: u32, max: u32| ((len as f64 * ratio / 2.0).round() as u32 * 2).min(max & !1).max(2);
    (side(w, sw), side(h, sh))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(downscale: Downscale, size: (u32, u32), screen: (u16, u16), any: bool) -> (u32, u32) {
        Want { fps: 60, downscale, screen }.frame(size, any)
    }

    #[test]
    fn large_screens_are_halved() {
        use Downscale::*;
        for any in [false, true] {
            assert_eq!(frame(Auto, (1920, 1080), (0, 0), any), (1920, 1080));
            assert_eq!(frame(Auto, (3840, 2160), (0, 0), any), (1920, 1080));
            assert_eq!(frame(Auto, (2160, 3840), (0, 0), any), (1080, 1920)); // 세로로 돌린 모니터
            assert_eq!(frame(Off, (3840, 2160), (0, 0), any), (3840, 2160));
            assert_eq!(frame(Off, (6016, 3384), (0, 0), any), (3008, 1692)); // 인코더의 한계
            assert_eq!(frame(Half, (1920, 1080), (0, 0), any), (960, 540));
            // 늘 짝수
            assert_eq!(frame(Off, (1367, 769), (0, 0), any), (1366, 768));
            assert_eq!(frame(Half, (1366, 770), (0, 0), any), (682, 384));
        }
    }

    #[test]
    fn never_more_than_the_device_can_show() {
        use Downscale::*;
        assert_eq!(frame(Auto, (3024, 1890), (1920, 1080), true), (1728, 1080));
        assert_eq!(frame(Auto, (3024, 1964), (1920, 1200), true), (1848, 1200));
        assert_eq!(frame(Auto, (6016, 3384), (1920, 1080), true), (1920, 1080));
        assert_eq!(frame(Auto, (3024, 1890), (1718, 921), true), (1474, 920)); // 홀수 크기의 창을 화면으로 쓰는 기기
        // 기기의 화면이 더 크거나 거의 같으면 그대로
        assert_eq!(frame(Auto, (1920, 1200), (3840, 2160), true), (1920, 1200));
        assert_eq!(frame(Auto, (1920, 1200), (1920, 1160), true), (1920, 1200));
        // 큰 화면끼리: 그래도 너무 크면 절반
        assert_eq!(frame(Auto, (6016, 3384), (5120, 2880), true), (3008, 1692));
        // 사용자가 정했거나 아무 크기로나 줄일 수 없으면 기기의 화면은 보지 않는다
        assert_eq!(frame(Off, (3024, 1890), (1920, 1080), true), (3024, 1890));
        assert_eq!(frame(Half, (3024, 1890), (1920, 1080), true), (1512, 944));
        assert_eq!(frame(Auto, (3024, 1890), (1920, 1080), false), (3024, 1890));
    }
}
