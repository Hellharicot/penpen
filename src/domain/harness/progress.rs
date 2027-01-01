//! Pure macro progress snapshot types for the CODE harness (Stories, Objectives, Plan, and Build backlog).

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoryProgress {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub objectives: Vec<String>,
    pub stage: ObjectiveStage,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ObjectiveStage {
    #[default]
    Draft,
    Planned,
    InProgress,
    Done,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ObjectiveProgress {
    pub id: String,
    pub title: String,
    pub given: String,
    pub when: String,
    pub then: String,
    pub examples: Vec<String>,
    pub covers: Vec<String>,
    pub stage: ObjectiveStage,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IncrementStage {
    #[default]
    Queued,
    Auditing,
    Planning,
    Planned,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IncrementProgress {
    pub id: String,
    pub previous: String,
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub removed: Vec<String>,
    pub stage: IncrementStage,
    pub objectives_count: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TaskStage {
    #[default]
    Pending,
    InProgress,
    Done,
    Superseded,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskProgress {
    pub id: String,
    pub title: String,
    pub description: String,
    pub oracle: String,
    pub depends_on: Vec<String>,
    pub covers: Vec<String>,
    pub notes: String,
    pub stage: TaskStage,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DeliverableStage {
    Drafting,
    #[default]
    Planned,
    Stale,
    Superseded,
    Building,
    Built,
    Done,
    Reviewing,
    Reviewed,
    Merged,
}

impl DeliverableStage {
    pub fn is_done(self) -> bool {
        matches!(
            self,
            Self::Done | Self::Reviewed | Self::Merged | Self::Superseded
        )
    }

    pub fn is_active(self) -> bool {
        matches!(self, Self::Building | Self::Built | Self::Reviewing)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeliverableProgress {
    pub id: String,
    pub title: String,
    pub story: String,
    pub increment: String,
    pub description: String,
    pub covers: Vec<String>,
    pub removes: Vec<String>,
    pub depends_on: Vec<String>,
    pub acceptance: String,
    pub commit_type: String,
    pub scope: String,
    pub stage: DeliverableStage,
    pub tasks_done: usize,
    pub tasks_total: usize,
    pub tasks: Vec<TaskProgress>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FinalReviewStage {
    #[default]
    Pending,
    Running,
    Approved,
    ChangesRequested,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HarnessProgress {
    pub specs_objectives: usize,
    pub specs_locked: bool,
    pub stories: Vec<StoryProgress>,
    pub objectives: Vec<ObjectiveProgress>,
    pub increments: Vec<IncrementProgress>,
    pub deliverables: Vec<DeliverableProgress>,
    pub final_review: FinalReviewStage,
}

impl HarnessProgress {
    pub fn stories_counts(&self) -> (usize, usize) {
        let done = self
            .stories
            .iter()
            .filter(|s| s.stage == ObjectiveStage::Done)
            .count();
        (done, self.stories.len())
    }

    pub fn objectives_counts(&self) -> (usize, usize) {
        let done = self
            .objectives
            .iter()
            .filter(|o| o.stage == ObjectiveStage::Done)
            .count();
        (done, self.objectives.len())
    }

    pub fn plan_counts(&self) -> (usize, usize) {
        let done = self
            .increments
            .iter()
            .filter(|i| i.stage == IncrementStage::Planned)
            .count();
        (done, self.increments.len())
    }

    pub fn build_counts(&self) -> (usize, usize) {
        let done = self
            .deliverables
            .iter()
            .filter(|d| d.stage.is_done())
            .count();
        (done, self.deliverables.len())
    }

    /// Fractional build completion in `[0.0, 1.0]`, weighting individual tasks as well as
    /// deliverable reviews so the macro bar moves smoothly during a build.
    pub fn build_ratio(&self) -> f32 {
        if self.deliverables.is_empty() {
            return 0.0;
        }
        let mut units_done = 0.0f32;
        let mut units_total = 0.0f32;
        for d in &self.deliverables {
            let weight = (d.tasks_total.max(1) + 1) as f32;
            units_total += weight;
            units_done += match d.stage {
                DeliverableStage::Done
                | DeliverableStage::Reviewed
                | DeliverableStage::Merged
                | DeliverableStage::Superseded => weight,
                DeliverableStage::Reviewing | DeliverableStage::Built => {
                    d.tasks_total.max(1) as f32 + 0.5
                }
                DeliverableStage::Building => d.tasks_done.min(d.tasks_total) as f32,
                DeliverableStage::Drafting
                | DeliverableStage::Planned
                | DeliverableStage::Stale => 0.0,
            };
        }
        if units_total == 0.0 {
            0.0
        } else {
            (units_done / units_total).clamp(0.0, 1.0)
        }
    }
}
