//! Tauri 的 preventOverflow 只在创建窗口时生效。跨屏后按目标工作区重新限制内容尺寸。
use std::cell::Cell;
use tauri::{LogicalSize, Manager, PhysicalSize, WebviewWindow, WindowEvent};

// Return content minimum, fitted content size and remaining travel for the
// window origin. The native size change can take effect asynchronously.
fn fit_axis(work: u32, outer: u32, inner: u32, minimum: u32) -> (u32, u32, u32) {
    let available = work.saturating_sub(outer.saturating_sub(inner)).max(1);
    let minimum = minimum.min(available);
    let fitted = inner.clamp(minimum, available);
    (minimum, fitted, available - fitted)
}

pub fn install(window: &WebviewWindow) {
    let Some(config) = window
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == window.label())
    else {
        return;
    };
    let minimum = LogicalSize::new(
        config.min_width.unwrap_or_default(),
        config.min_height.unwrap_or_default(),
    );
    let previous = Cell::new(None);
    let main = window.clone();
    let fit = move || -> tauri::Result<()> {
        let Some(monitor) = main.current_monitor()? else {
            return Ok(());
        };
        let work = monitor.work_area();
        let scale = monitor.scale_factor();
        let key = (work.position, work.size, scale);
        if previous.get() == Some(key) || work.size.width == 0 || work.size.height == 0 {
            return Ok(());
        }
        if main.is_minimized()? || main.is_maximized()? || main.is_fullscreen()? {
            return Ok(());
        }
        let inner = main.inner_size()?;
        let outer = main.outer_size()?;
        if inner.width == 0 || inner.height == 0 {
            return Ok(());
        }
        let min = minimum.to_physical::<u32>(scale);
        let (min_w, width, travel_x) =
            fit_axis(work.size.width, outer.width, inner.width, min.width);
        let (min_h, height, travel_y) =
            fit_axis(work.size.height, outer.height, inner.height, min.height);

        // 设置最小尺寸本身可能触发 Resized。仅在显示器、工作区或 DPI 变化时处理一次。
        let startup = previous.replace(Some(key)).is_none();
        let adjusted = PhysicalSize::new(min_w, min_h);
        if !startup || adjusted != min {
            main.set_min_size(Some(adjusted))?;
        }
        let size = PhysicalSize::new(width, height);
        if inner != size {
            main.set_size(size)?;
        }
        if startup {
            // 小屏上的系统默认位置可能使初始窗口越界。之后的拖动交给用户和窗口管理器。
            if let Ok(position) = main.outer_position() {
                let mut origin = position;
                let area = work.position;
                origin.x = position
                    .x
                    .clamp(area.x, area.x.saturating_add_unsigned(travel_x));
                origin.y = position
                    .y
                    .clamp(area.y, area.y.saturating_add_unsigned(travel_y));
                if origin != position {
                    main.set_position(origin)?;
                }
            }
        }
        Ok(())
    };
    let _ = fit();
    window.on_window_event(move |event| {
        if matches!(
            event,
            WindowEvent::Moved(_)
                | WindowEvent::Resized(_)
                | WindowEvent::ScaleFactorChanged { .. }
        ) {
            let _ = fit();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_preserves_manual_size_and_restores_configured_minimum() {
        assert_eq!(fit_axis(1920, 1256, 1240, 960), (960, 1240, 664));
        assert_eq!(fit_axis(1920, 1066, 1050, 960), (960, 1050, 854));
        assert_eq!(fit_axis(1080, 600, 560, 640), (640, 640, 400));
    }

    #[test]
    fn startup_position_uses_the_resized_window_including_its_frame() {
        // A 16 px frame leaves 224 px for positioning after 800 grows to 960.
        assert_eq!(fit_axis(1200, 816, 800, 960), (960, 960, 224));
        assert_eq!(fit_axis(1200, 1316, 1300, 960), (960, 1184, 0));
    }

    #[test]
    fn fit_accounts_for_taskbar_decorations_and_display_scaling() {
        assert_eq!(fit_axis(1024, 1256, 1240, 960), (960, 1008, 0));
        assert_eq!(fit_axis(720, 860, 820, 640), (640, 680, 0));
        let min = LogicalSize::new(960., 640.).to_physical::<u32>(1.25);
        assert_eq!(fit_axis(720, 1075, 1025, min.height), (670, 670, 0));
        assert_eq!(fit_axis(900, 900, 900, min.height), (800, 900, 0));
    }
}
