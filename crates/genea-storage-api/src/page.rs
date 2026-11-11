use serde::{Deserialize, Serialize};

/// Page request shared by list/search methods.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRequest {
    pub limit: u32,
    pub offset: u32,
}

impl PageRequest {
    #[must_use]
    pub fn new(limit: u32, offset: u32) -> Self {
        Self {
            limit: limit.clamp(1, 500),
            offset,
        }
    }

    #[must_use]
    pub fn first(limit: u32) -> Self {
        Self::new(limit, 0)
    }
}

impl Default for PageRequest {
    fn default() -> Self {
        Self::new(50, 0)
    }
}

/// A page of results plus the total count matching the filter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub total: u64,
    pub limit: u32,
    pub offset: u32,
}

impl<T> Page<T> {
    #[must_use]
    pub fn new(items: Vec<T>, total: u64, request: PageRequest) -> Self {
        Self {
            items,
            total,
            limit: request.limit,
            offset: request.offset,
        }
    }

    #[must_use]
    pub fn empty(request: PageRequest) -> Self {
        Self {
            items: Vec::new(),
            total: 0,
            limit: request.limit,
            offset: request.offset,
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    #[must_use]
    pub fn has_more(&self) -> bool {
        u64::from(self.offset) + self.items.len() as u64 > 0
            && u64::from(self.offset) + (self.items.len() as u64) < self.total
    }
}

impl<T> Default for Page<T> {
    fn default() -> Self {
        Self::empty(PageRequest::default())
    }
}
