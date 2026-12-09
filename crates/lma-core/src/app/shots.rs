#[derive(Default)]
pub(super) struct ShotStack {
    shots: Vec<Vec<u8>>,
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
    }

    pub(super) fn len(&self) -> usize {
        self.shots.len()
    }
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
        assert_eq!(s.take(), vec![vec![2], vec![3], vec![4]], "oldest dropped, newest kept, in order");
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

    #[test]
    fn a_zero_cap_refuses_every_shot() {
        let mut s = ShotStack::default();
        s.push(vec![1], 0);
        assert_eq!(s.len(), 0);
    }
}
