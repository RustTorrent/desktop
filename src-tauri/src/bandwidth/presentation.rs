use chrono::{DateTime, Local, LocalResult, NaiveDate, TimeZone};

use super::{BandwidthStatus, ProfileDuration, ScheduledChange, TemporaryProfile};
use crate::i18n::{tf, tr};

pub(crate) fn next_change_label(change: &ScheduledChange) -> String {
    transition_label(change.alternative, &change.at, Local::now().date_naive())
}

impl ProfileDuration {
    pub(crate) fn label(self) -> &'static str {
        tr(match self {
            Self::QuarterHour => "15 minutos",
            Self::OneHour => "1 hora",
            Self::TwoHours => "2 horas",
        })
    }
}

impl TemporaryProfile {
    pub(crate) fn time(self) -> String {
        local_clock(&self.until.with_timezone(&Local))
    }

    pub(crate) fn label(self) -> String {
        let text = if self.alternative { "Alternativo hasta las {0}" } else { "Normal hasta las {0}" };
        tf(text, &[&self.time()])
    }
}

impl BandwidthStatus {
    pub(crate) fn temporary_command(self) -> &'static str {
        tr(if self.temporary.is_some() {
            "Finalizar perfil temporal"
        } else if self.alternative {
            "Usar Normal durante"
        } else {
            "Usar Alternativo durante"
        })
    }
}

fn local_clock<T: TimeZone>(at: &DateTime<T>) -> String
where
    T::Offset: std::fmt::Display,
{
    // An autumn clock change can give two different instants the same local time.
    match at.timezone().from_local_datetime(&at.naive_local()) {
        LocalResult::Ambiguous(..) => at.format("%H:%M (UTC%:z)").to_string(),
        _ => at.format("%H:%M").to_string(),
    }
}

impl ScheduledChange {
    /// The forecast names the profile at the next transition. Show the
    /// opposite profile for the interval between saving and that transition.
    pub(crate) fn preview_until(&self, today: NaiveDate) -> String {
        let profile = if self.alternative { tr("Normal") } else { tr("Alternativo") };
        let time = local_clock(&self.at);
        let date = self.at.date_naive();
        if date == today {
            tf("Al guardar · {0} hasta las {1} de hoy", &[&profile, &time])
        } else if Some(date) == today.succ_opt() {
            tf("Al guardar · {0} hasta mañana a las {1}", &[&profile, &time])
        } else {
            let date = date.format(tr("%d/%m/%Y")).to_string();
            tf("Al guardar · {0} hasta el {1} a las {2}", &[&profile, &date, &time])
        }
    }
}

fn transition_label<T: TimeZone>(alternative: bool, at: &DateTime<T>, today: NaiveDate) -> String
where
    T::Offset: std::fmt::Display,
{
    let profile = if alternative { tr("Alternativo") } else { tr("Normal") };
    let time = local_clock(at);
    let date = at.date_naive();
    if date == today {
        tf("Cambiará a {0} hoy a las {1}", &[&profile, &time])
    } else if Some(date) == today.succ_opt() {
        tf("Cambiará a {0} mañana a las {1}", &[&profile, &time])
    } else {
        let date = date.format(tr("%d/%m/%Y")).to_string();
        tf("Cambiará a {0} el {1} a las {2}", &[&profile, &date, &time])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;

    #[test]
    fn change_text_uses_the_local_calendar_and_names_the_target_profile() {
        let zone = FixedOffset::east_opt(7 * 3600).unwrap();
        let at = zone.with_ymd_and_hms(2027, 1, 1, 0, 15, 0).unwrap();
        let today = at.date_naive();
        assert_eq!(transition_label(true, &at, today),
            tf("Cambiará a {0} hoy a las {1}", &[&tr("Alternativo"), &"00:15"]));
        assert_eq!(transition_label(false, &at, today.pred_opt().unwrap()),
            tf("Cambiará a {0} mañana a las {1}", &[&tr("Normal"), &"00:15"]));
        let previous_week = today - chrono::Days::new(7);
        let date = today.format(tr("%d/%m/%Y")).to_string();
        assert_eq!(transition_label(true, &at, previous_week),
            tf("Cambiará a {0} el {1} a las {2}", &[&tr("Alternativo"), &date, &"00:15"]));
    }
}
