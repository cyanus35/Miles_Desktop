//! 캡처한 소리(f32)를 좌우 한 쌍씩으로 정리한다. macOS 소리 캡처가 쓰며, 시스템 호출이 없어 어디서나 시험할 수 있다.

/// 소리 버퍼 하나. `channels` = 이 버퍼에 번갈아 들어 있는 채널 수 (채널마다 버퍼가 따로면 1)
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plane<'a> {
    pub data: &'a [f32],
    pub channels: usize,
}

/// 한 덩어리로 온 소리를 버퍼로 나눈다. `planar` = 한 채널이 다 나온 뒤에 다음 채널이 이어진다
pub fn planes(data: &[f32], channels: usize, planar: bool) -> Vec<Plane<'_>> {
    if channels == 0 {
        return Vec::new();
    }
    if !planar {
        return vec![Plane { data, channels }];
    }
    let len = data.len() / channels;
    (0..channels).map(|c| Plane { data: &data[c * len..][..len], channels: 1 }).collect()
}

/// 버퍼들 → L, R, L, R … (`frames` 쌍). 모노면 양쪽에 같은 소리를 넣고, 셋째 채널부터는 쓰지 않는다.
/// 데이터가 모자란 자리는 무음. 읽을 채널이 하나도 없으면 빈 값
pub fn stereo(planes: &[Plane], frames: usize) -> Vec<f32> {
    let mut channels = planes.iter().flat_map(|p| (0..p.channels).map(move |c| (p.data.get(c..).unwrap_or(&[]), p.channels)));
    let Some(left) = channels.next() else { return Vec::new() };
    let right = channels.next().unwrap_or(left);
    let mut out = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        for (data, step) in [left, right] {
            out.push(data.get(i * step).copied().unwrap_or(0.0));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const WANT: [f32; 6] = [1.0, -1.0, 2.0, -2.0, 3.0, -3.0];

    #[test]
    fn one_buffer_per_channel() {
        let (l, r) = ([1.0, 2.0, 3.0], [-1.0, -2.0, -3.0]);
        let p = [Plane { data: &l, channels: 1 }, Plane { data: &r, channels: 1 }];
        assert_eq!(stereo(&p, 3), WANT);
    }

    #[test]
    fn one_block_with_all_channels() {
        // 채널이 차례로 이어진 것과 번갈아 들어 있는 것
        assert_eq!(stereo(&planes(&[1.0, 2.0, 3.0, -1.0, -2.0, -3.0], 2, true), 3), WANT);
        assert_eq!(stereo(&planes(&WANT, 2, false), 3), WANT);
        // 채널 뒤에 남는 자리가 있어도 채널의 시작은 어긋나지 않는다
        assert_eq!(stereo(&planes(&[1.0, 2.0, 3.0, 0.0, -1.0, -2.0, -3.0, 0.0], 2, true), 3), WANT);
    }

    #[test]
    fn mono_and_surround() {
        assert_eq!(stereo(&planes(&[1.0, 2.0], 1, true), 2), [1.0, 1.0, 2.0, 2.0]);
        assert_eq!(stereo(&planes(&[1.0, -1.0, 9.0, 2.0, -2.0, 9.0], 3, false), 2), [1.0, -1.0, 2.0, -2.0]);
        assert_eq!(stereo(&planes(&[1.0, 2.0, -1.0, -2.0, 9.0, 9.0], 3, true), 2), [1.0, -1.0, 2.0, -2.0]);
    }

    #[test]
    fn missing_data_is_silence() {
        assert_eq!(stereo(&planes(&[1.0, -1.0], 2, false), 2), [1.0, -1.0, 0.0, 0.0]);
        assert_eq!(stereo(&planes(&[], 2, true), 1), [0.0, 0.0]);
        assert!(stereo(&planes(&[1.0], 0, true), 1).is_empty());
        assert!(stereo(&[], 4).is_empty());
    }
}
