pub mod paint;
pub mod scene;
pub mod scene_nodes;
pub mod view;
pub use desktop_model::viewmodels::flow_canvas::{engine, snapshot};

pub use desktop_model::viewmodels::flow_canvas::{
    CANVAS_STAGE_HEIGHT_PX, COMPLETION_EXIT_SECS, CubicBezier, FlowLayout, HUB_RIPPLE_SECS,
    HoverTarget, LIVE_PULSE_CYCLE_SECS, LIVE_TPS_WINDOW_MS, MAX_AGENT_NODES,
    MAX_CONCURRENT_FLIGHTS, MAX_PROVIDER_NODES, METER_TICK_COUNT, NodePosition, Vec2,
    ease_in_out_cubic, ease_out_cubic, lane_y_positions,
};
pub use view::FlowCanvasView;
