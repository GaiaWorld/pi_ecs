//! Dense birth-domain directory with two inline slots.
use pi_ecs_types::error::{EcsError, ErrorKind, Report};

pub(crate) struct DomainArrays<A> {
    first: A,
    second: Option<A>,
    overflow: Box<[A]>,
}

impl<A> DomainArrays<A> {
    pub(crate) fn len(&self) -> usize {
        1 + usize::from(self.second.is_some()) + self.overflow.len()
    }
    /// Builds the nonempty prefix 0..domains. No separate length is stored.
    pub(crate) fn with_domains(domains: usize, mut create: impl FnMut() -> A) -> Self {
        assert!(domains > 0);
        Self {
            first: create(),
            second: (domains > 1).then(&mut create),
            overflow: (2..domains).map(|_| create()).collect(),
        }
    }

    #[inline]
    pub(crate) fn domain(&self, index: usize) -> Option<&A> {
        match index {
            0 => Some(&self.first),
            1 => self.second.as_ref(),
            _ => self.overflow.get(index - 2),
        }
    }

    pub(crate) fn domain_mut(&mut self, index: usize) -> Option<&mut A> {
        match index {
            0 => Some(&mut self.first),
            1 => self.second.as_mut(),
            _ => self.overflow.get_mut(index - 2),
        }
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &A> + '_ {
        std::iter::once(&self.first)
            .chain(self.second.iter())
            .chain(self.overflow.iter())
    }

    /// Extends the dense prefix on demand, leaving existing domain values intact.
    pub(crate) fn ensure_domain(
        &mut self,
        index: usize,
        mut create: impl FnMut() -> A,
    ) -> Result<&mut A, EcsError> {
        if index >= 2 {
            let needed = index - 1;
            if needed > self.overflow.len() {
                let mut expanded = Vec::new();
                expanded.try_reserve_exact(needed).map_err(|cause| {
                    Report::new(ErrorKind::ResourceExhausted).attach_opaque(cause)
                })?;
                let second = self.second.is_none().then(&mut create);
                let added = needed - self.overflow.len();
                expanded.resize_with(added, create);
                expanded.extend(std::mem::take(&mut self.overflow).into_vec());
                expanded.rotate_left(added);
                if let Some(second) = second {
                    self.second = Some(second);
                }
                self.overflow = expanded.into_boxed_slice();
            }
        } else if index == 1 && self.second.is_none() {
            self.second = Some(create());
        }
        Ok(self
            .domain_mut(index)
            .expect("requested domain was prepared"))
    }
}
