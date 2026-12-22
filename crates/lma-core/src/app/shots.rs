#[derive(Default)]
pub(super) struct ShotStack {
    shots: Vec<Vec<u8>>,
    cleared: u64,
}

impl ShotStack {
    pub(super) fn push(&mut self, shot: Vec<u8>, cap: usize) {
        if cap == 0 {
            return;
        }
        self.shots.push(shot);
        while self.shots.len() > cap {
            self.shots.remove(0);
        }
    }

    pub(super) fn take(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.shots)
    }

    pub(super) fn clear(&mut self) {
        self.shots.clear();
        self.cleared += 1;
    }

    pub(super) fn len(&self) -> usize {
        self.shots.len()
    }
}

pub(super) async fn stage_after(
    shots: &std::sync::Mutex<ShotStack>,
    take: impl Future<Output = Option<Vec<u8>>>,
    cap: usize,
) -> Option<usize> {
    let began = shots.lock().expect("shots lock").cleared;
    let png = take.await?;
    let mut s = shots.lock().expect("shots lock");
    if s.cleared != began {
        return None;
    }
    s.push(png, cap);
    Some(s.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_keeps_order_until_the_cap_then_drops_the_oldest() {
        let mut s = ShotStack::default();
        s.push(vec![1], 3);
        s.push(vec![2], 3);
        s.push(vec![3], 3);
        s.push(vec![4], 3);
        assert_eq!(s.len(), 3);
        assert_eq!(
            s.take(),
            vec![vec![2], vec![3], vec![4]],
            "oldest dropped, newest kept, in order"
        );
    }

    #[test]
    fn take_empties_the_stack_and_clear_too() {
        let mut s = ShotStack::default();
        s.push(vec![1], 4);
        assert_eq!(s.take(), vec![vec![1]]);
        assert_eq!(s.len(), 0, "take drains");
        s.push(vec![9], 4);
        s.clear();
        assert_eq!(s.len(), 0, "clear drains");
        assert!(s.take().is_empty());
    }

    #[tokio::test]
    async fn a_shot_still_being_taken_when_the_stack_is_cleared_is_dropped() {
        let shots = std::sync::Mutex::new(ShotStack::default());
        shots.lock().unwrap().push(vec![1], 4);
        let (go, wait) = tokio::sync::oneshot::channel::<()>();
        let slow = async {
            wait.await.unwrap();
            Some(vec![2])
        };
        let clear_then_finish = async {
            tokio::task::yield_now().await;
            shots.lock().unwrap().clear();
            go.send(()).unwrap();
        };
        let (staged, ()) = tokio::join!(stage_after(&shots, slow, 4), clear_then_finish);
        assert_eq!(staged, None);
        assert_eq!(shots.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn a_shot_started_after_a_clear_is_kept() {
        let shots = std::sync::Mutex::new(ShotStack::default());
        shots.lock().unwrap().push(vec![1], 4);
        shots.lock().unwrap().clear();
        assert_eq!(stage_after(&shots, async { Some(vec![2]) }, 4).await, Some(1));
        assert_eq!(stage_after(&shots, async { Some(vec![3]) }, 4).await, Some(2));
        assert_eq!(stage_after(&shots, async { None }, 4).await, None);
        assert_eq!(shots.lock().unwrap().take(), vec![vec![2], vec![3]]);
    }

    #[tokio::test]
    async fn spending_the_stack_does_not_drop_a_shot_in_flight() {
        let shots = std::sync::Mutex::new(ShotStack::default());
        let (go, wait) = tokio::sync::oneshot::channel::<()>();
        let slow = async {
            wait.await.unwrap();
            Some(vec![2])
        };
        let take_then_finish = async {
            tokio::task::yield_now().await;
            assert!(shots.lock().unwrap().take().is_empty());
            go.send(()).unwrap();
        };
        let (staged, ()) = tokio::join!(stage_after(&shots, slow, 4), take_then_finish);
        assert_eq!(staged, Some(1));
    }

    #[test]
    fn a_zero_cap_refuses_every_shot() {
        let mut s = ShotStack::default();
        s.push(vec![1], 0);
        assert_eq!(s.len(), 0);
    }
}
