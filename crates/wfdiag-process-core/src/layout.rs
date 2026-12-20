//! Persist presentation preferences only. No selection, authority or filter.
use crate::Need;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    List,
    Tree,
    Io,
}
impl Mode {
    pub const ALL: [Self; 3] = [Self::List, Self::Tree, Self::Io];
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::List => "Processes",
            Self::Tree => "Tree",
            Self::Io => "I/O",
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Speed {
    Fast,
    #[default]
    Balanced,
    Slow,
    LowPower,
}
impl Speed {
    pub const ALL: [Self; 4] = [Self::Fast, Self::Balanced, Self::Slow, Self::LowPower];
    #[must_use]
    pub const fn millis(self) -> u64 {
        match self {
            Self::Fast => 500,
            Self::Balanced => 1000,
            Self::Slow => 2000,
            Self::LowPower => 5000,
        }
    }
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fast => "500 ms",
            Self::Balanced => "1 second",
            Self::Slow => "2 seconds",
            Self::LowPower => "5 seconds",
        }
    }
}

macro_rules! columns {
    ($($key:ident $title:literal $width:literal $need:ident),+,) => {
        #[derive(Clone,Copy,Debug,PartialEq,Eq,Hash,Serialize,Deserialize)]
        #[serde(rename_all="snake_case")]
        pub enum Column {$($key,)+}
        impl Column {
            pub const ALL:&'static[Self]=&[$(Self::$key,)+];
            #[must_use] pub const fn label(self)->&'static str{match self{$(Self::$key=>$title,)+}}
            #[must_use] pub const fn width(self)->u16{match self{$(Self::$key=>$width,)+}}
            #[must_use] pub const fn needs(self)->Need{match self{$(Self::$key=>Need::$need,)+}}
        }
    }
}
columns! {
    Name "Process" 264 NONE,
    Pid "PID" 76 NONE,
    Parent "Parent PID" 102 NONE,
    User "Owner" 174 OWNER,
    Cpu "CPU" 122 NONE,
    Memory "Memory" 154 NONE,
    MemoryPercent "RAM %" 109 NONE,
    Private "Private RAM" 133 NONE,
    Shared "Shared RAM" 133 NONE,
    Virtual "Virtual" 129 NONE,
    Gpu "GPU" 107 GPU,
    GpuMemory "GPU memory" 133 GPU_MEMORY,
    Npu "NPU" 107 NPU,
    NpuMemory "NPU memory" 133 NPU_MEMORY,
    IoRate "I/O rate" 146 NONE,
    ReadRate "Read/s" 132 NONE,
    WriteRate "Write/s" 132 NONE,
    Read "Read total" 132 NONE,
    Written "Write total" 132 NONE,
    Time "CPU time" 122 NONE,
    Started "Started" 167 NONE,
    Threads "Threads" 94 NONE,
    Handles "Handles" 94 NONE,
    Status "State" 110 NONE,
    Priority "Base priority" 130 NONE,
    Class "Priority" 126 CLASS,
    Architecture "Architecture" 123 ARCH,
    Elevated "Elevated" 99 ELEVATED,
    Efficiency "Efficiency" 102 ECO,
    Image "Image file" 150 IMAGE,
}
impl Column {
    #[must_use]
    pub const fn text(self) -> bool {
        matches!(
            self,
            Self::Name
                | Self::User
                | Self::Status
                | Self::Class
                | Self::Architecture
                | Self::Elevated
                | Self::Efficiency
                | Self::Image
        )
    }
    #[must_use]
    pub const fn min(self) -> u16 {
        if matches!(self, Self::Name) { 144 } else { 72 }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    pub column: Column,
    pub width: u16,
}
impl From<Column> for Slot {
    fn from(column: Column) -> Self {
        Self {
            column,
            width: column.width(),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub columns: Vec<Slot>,
    pub sort: Column,
    pub descending: bool,
}
impl Layout {
    #[must_use]
    pub fn for_mode(mode: Mode) -> Self {
        use Column::{
            Cpu, Handles, IoRate, Memory, Name, Parent, Pid, ReadRate, Status, WriteRate,
        };
        let (cols, sort) = match mode {
            Mode::List => (vec![Name, Cpu, Memory, Status], Cpu),
            Mode::Tree => (vec![Name, Pid, Parent, Cpu, Memory, Status], Name),
            Mode::Io => (
                vec![Name, Pid, IoRate, ReadRate, WriteRate, Handles],
                IoRate,
            ),
        };
        Self {
            columns: cols.into_iter().map(Into::into).collect(),
            sort,
            descending: !sort.text(),
        }
    }
    pub fn normalize(&mut self) {
        let mut found = Vec::new();
        self.columns.retain_mut(|s| {
            if found.contains(&s.column) {
                return false;
            }
            found.push(s.column);
            s.width = s.width.clamp(s.column.min(), 640);
            true
        });
        if let Some(i) = self.position(Column::Name) {
            self.columns[..=i].rotate_right(1);
        } else {
            self.columns.insert(0, Column::Name.into());
        }
        if self.position(self.sort).is_none() {
            self.columns.push(self.sort.into());
        }
    }
    #[must_use]
    pub fn position(&self, c: Column) -> Option<usize> {
        self.columns.iter().position(|s| s.column == c)
    }
    pub fn sort_by(&mut self, c: Column) {
        self.descending = if self.sort == c {
            !self.descending
        } else {
            !c.text()
        };
        self.sort = c;
        self.normalize();
    }
    pub fn edit(&mut self, c: Column, action: Edit) {
        if let Some(i) = self.position(c) {
            match action {
                Edit::Show(false) if c != Column::Name => {
                    self.columns.remove(i);
                    if self.sort == c {
                        self.sort = Column::Name;
                        self.descending = false;
                    }
                }
                Edit::Earlier if i > 1 => self.columns.swap(i, i - 1),
                Edit::Later if i > 0 && i + 1 < self.columns.len() => self.columns.swap(i, i + 1),
                Edit::Resize(n) => self.columns[i].width = n,
                _ => {}
            }
        } else if action == Edit::Show(true) {
            self.columns.push(c.into());
        }
        self.normalize();
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Show(bool),
    Earlier,
    Later,
    Resize(u16),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Preferences {
    pub speed: Speed,
    pub mode: Mode,
    pub list: Layout,
    pub tree: Layout,
    pub io: Layout,
}
impl Default for Preferences {
    fn default() -> Self {
        Self {
            speed: Speed::default(),
            mode: Mode::List,
            list: Layout::for_mode(Mode::List),
            tree: Layout::for_mode(Mode::Tree),
            io: Layout::for_mode(Mode::Io),
        }
    }
}
impl Preferences {
    pub fn normalize(&mut self) {
        self.list.normalize();
        self.tree.normalize();
        self.io.normalize();
    }
    #[must_use]
    pub const fn current(&self) -> &Layout {
        match self.mode {
            Mode::List => &self.list,
            Mode::Tree => &self.tree,
            Mode::Io => &self.io,
        }
    }
    pub const fn current_mut(&mut self) -> &mut Layout {
        match self.mode {
            Mode::List => &mut self.list,
            Mode::Tree => &mut self.tree,
            Mode::Io => &mut self.io,
        }
    }
}

/// A single open toolbar section. The inspector has its own focus and
/// reviewed commands, independent of these optional presentation controls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tools {
    Filters,
    View,
}
impl Tools {
    /// Closing the owner picker releases the all-owner lookup unless
    /// the user actually selected an owner or sorted on that column.
    pub fn toggle(self, open: &mut Option<Self>, query: &mut crate::Query) {
        *open = (*open != Some(self)).then_some(self);
        query.owners = *open == Some(Self::Filters);
    }
}

/// Use a second line for commands instead of clipping the search field.
/// Inputs are in logical pixels after accounting for text magnification.
#[derive(Debug, PartialEq)]
pub struct Toolbar {
    pub stacked: bool,
    pub search: f64,
    pub columns: usize,
}
impl Toolbar {
    #[must_use]
    pub fn fit(width: f64) -> Self {
        let width = if width.is_finite() { width.max(1.) } else { 1. };
        let stacked = width < 495.;
        let search = if stacked {
            width.min(325.)
        } else {
            (width - 310.).min(320.)
        };
        Self {
            stacked,
            search,
            columns: if width < 296. { 2 } else { 3 },
        }
    }
}
impl Layout {
    /// Only the uncustomized first view contracts automatically. A custom
    /// width, saved column or an advanced view keeps its exact geometry.
    #[must_use]
    pub fn fitted(&self, available: f64) -> Vec<Slot> {
        let mut slots = self.columns.clone();
        if slots.iter().map(|s| s.column).eq([
            Column::Name,
            Column::Cpu,
            Column::Memory,
            Column::Status,
        ]) && slots.iter().all(|s| s.width == s.column.width())
            && available < 738.
        {
            for (slot, width) in slots.iter_mut().zip([176, 88, 122, 98]) {
                slot.width = width;
            }
        }
        slots
    }
}
