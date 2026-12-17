-- Career Hub Platform - Initial PostgreSQL 17 Schema
-- Extensions
CREATE EXTENSION IF NOT EXISTS pg_trgm;
CREATE EXTENSION IF NOT EXISTS pgcrypto;

-- Helper function to keep updated_at fresh on UPDATE
CREATE OR REPLACE FUNCTION set_updated_at()
RETURNS TRIGGER AS $$
BEGIN
    NEW.updated_at = NOW();
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

-- 1. Candidate profiles
CREATE TABLE IF NOT EXISTS profiles (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name TEXT NOT NULL UNIQUE,
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    cv_md TEXT NOT NULL DEFAULT '',
    profile_yml TEXT NOT NULL DEFAULT '',
    article_digest_md TEXT NOT NULL DEFAULT '',
    voice_dna_md TEXT NOT NULL DEFAULT '',
    blacklist_json JSONB NOT NULL DEFAULT '[]'::jsonb,
    target_roles_json JSONB NOT NULL DEFAULT '[]'::jsonb,
    archetypes_json JSONB NOT NULL DEFAULT '[]'::jsonb,
    resume_mapping_json JSONB NOT NULL DEFAULT '{}'::jsonb,
    skills_config_json JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_profiles_is_active ON profiles (is_active);

DROP TRIGGER IF EXISTS trg_profiles_updated_at ON profiles;
CREATE TRIGGER trg_profiles_updated_at
    BEFORE UPDATE ON profiles
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

-- 2. LLM routing & provider settings
CREATE TABLE IF NOT EXISTS llm_settings (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    default_provider TEXT NOT NULL DEFAULT 'agy',
    bridge_url TEXT NOT NULL DEFAULT 'http://host.docker.internal:8099',
    providers_json JSONB NOT NULL DEFAULT '{}'::jsonb,
    tier_models_json JSONB NOT NULL DEFAULT '{}'::jsonb,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

DROP TRIGGER IF EXISTS trg_llm_settings_updated_at ON llm_settings;
CREATE TRIGGER trg_llm_settings_updated_at
    BEFORE UPDATE ON llm_settings
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

INSERT INTO llm_settings (id, default_provider, bridge_url, providers_json, tier_models_json)
VALUES (
    '00000000-0000-0000-0000-000000000001',
    'agy',
    'http://host.docker.internal:8099',
    '{"agy": {"enabled": true}, "openai": {"enabled": false}, "anthropic": {"enabled": false}, "gemini": {"enabled": false}}'::jsonb,
    '{"triage": "flash", "evaluate": "pro", "materials": "pro"}'::jsonb
)
ON CONFLICT (id) DO NOTHING;

-- 3. HeadHunter accounts
CREATE TABLE IF NOT EXISTS hh_accounts (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    label TEXT NOT NULL UNIQUE,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    search_url TEXT NOT NULL DEFAULT '',
    cookies_encrypted BYTEA,
    cookies_text TEXT NOT NULL DEFAULT '',
    resume_id TEXT,
    resumes_json JSONB NOT NULL DEFAULT '[]'::jsonb,
    force_letter BOOLEAN NOT NULL DEFAULT FALSE,
    max_responses INT,
    min_delay_sec INT NOT NULL DEFAULT 30,
    max_delay_sec INT NOT NULL DEFAULT 60,
    daily_limit INT NOT NULL DEFAULT 50,
    dry_run BOOLEAN NOT NULL DEFAULT FALSE,
    captcha_required BOOLEAN NOT NULL DEFAULT FALSE,
    captcha_url TEXT,
    last_run_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_hh_accounts_enabled ON hh_accounts (enabled);

DROP TRIGGER IF EXISTS trg_hh_accounts_updated_at ON hh_accounts;
CREATE TRIGGER trg_hh_accounts_updated_at
    BEFORE UPDATE ON hh_accounts
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

-- 4. Company aliases for deduplication & normalization
CREATE TABLE IF NOT EXISTS company_aliases (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    canonical_name TEXT NOT NULL,
    alias_name TEXT NOT NULL UNIQUE,
    normalized_alias TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_company_aliases_canonical ON company_aliases (canonical_name);
CREATE INDEX IF NOT EXISTS idx_company_aliases_normalized ON company_aliases (normalized_alias);
CREATE INDEX IF NOT EXISTS idx_company_aliases_normalized_trgm
    ON company_aliases USING GIN (normalized_alias gin_trgm_ops);

INSERT INTO company_aliases (canonical_name, alias_name, normalized_alias) VALUES
    ('Яндекс', 'Яндекс', 'яндекс'),
    ('Яндекс', 'Yandex', 'yandex'),
    ('Яндекс', 'ООО Яндекс', 'ооо яндекс'),
    ('Яндекс', 'Яндекс.Технологии', 'яндекс технологии'),
    ('Яндекс', 'Yandex Cloud', 'yandex cloud'),
    ('VK', 'VK', 'vk'),
    ('VK', 'ВК', 'вк'),
    ('VK', 'ООО ВК', 'ооо вк'),
    ('VK', 'VK Tech', 'vk tech'),
    ('VK', 'Mail.ru Group', 'mail ru group'),
    ('Авито', 'Авито', 'авито'),
    ('Авито', 'Avito', 'avito'),
    ('Авито', 'Авито Тех', 'авито тех'),
    ('Авито', 'Avito Tech', 'avito tech'),
    ('Т-Банк', 'Т-Банк', 'т банк'),
    ('Т-Банк', 'Тинькофф', 'тинькофф'),
    ('Т-Банк', 'T-Bank', 't bank'),
    ('Т-Банк', 'Tinkoff', 'tinkoff'),
    ('Т-Банк', 'АО ТБанк', 'ао тбанк'),
    ('Ozon', 'Ozon', 'ozon'),
    ('Ozon', 'Озон', 'озон'),
    ('Ozon', 'Ozon Tech', 'ozon tech'),
    ('Ozon', 'Озон Технологии', 'озон технологии'),
    ('Сбер', 'Сбер', 'сбер'),
    ('Сбер', 'Sber', 'sber'),
    ('Сбер', 'Сбербанк', 'сбербанк'),
    ('Сбер', 'СберТех', 'сбертех'),
    ('Сбер', 'SberTech', 'sbertech'),
    ('МТС', 'МТС', 'мтс'),
    ('МТС', 'MTS', 'mts'),
    ('МТС', 'MTS Digital', 'mts digital'),
    ('МТС', 'МТС Диджитал', 'мтс диджитал'),
    ('Wildberries', 'Wildberries', 'wildberries'),
    ('Wildberries', 'Вайлдберриз', 'вайлдберриз'),
    ('Wildberries', 'WB Tech', 'wb tech'),
    ('Wildberries', 'РВБ', 'рвб'),
    ('Альфа-Банк', 'Альфа-Банк', 'альфа банк'),
    ('Альфа-Банк', 'Alfa-Bank', 'alfa bank'),
    ('Альфа-Банк', 'Alfa Digital', 'alfa digital'),
    ('ВТБ', 'ВТБ', 'втб'),
    ('ВТБ', 'VTB', 'vtb'),
    ('ВТБ', 'Банк ВТБ', 'банк втб'),
    ('X5 Tech', 'X5 Tech', 'x5 tech'),
    ('X5 Tech', 'X5 Digital', 'x5 digital'),
    ('X5 Tech', 'X5 Group', 'x5 group'),
    ('Selectel', 'Selectel', 'selectel'),
    ('Selectel', 'Селектел', 'селектел'),
    ('Cloud.ru', 'Cloud.ru', 'cloud ru'),
    ('Cloud.ru', 'SberCloud', 'sbercloud'),
    ('Positive Technologies', 'Positive Technologies', 'positive technologies'),
    ('Positive Technologies', 'Позитив Текнолоджиз', 'позитив текнолоджиз'),
    ('Kaspersky', 'Kaspersky', 'kaspersky'),
    ('Kaspersky', 'Лаборатория Касперского', 'лаборатория касперского'),
    ('Kaspersky', 'АО Лаборатория Касперского', 'ао лаборатория касперского'),
    ('BI.ZONE', 'BI.ZONE', 'bi zone'),
    ('BI.ZONE', 'Бизон', 'бизон'),
    ('Контур', 'Контур', 'контур'),
    ('Контур', 'СКБ Контур', 'скб контур'),
    ('Контур', 'SKB Kontur', 'skb kontur'),
    ('2ГИС', '2ГИС', '2гис'),
    ('2ГИС', '2GIS', '2gis'),
    ('2ГИС', 'ДубльГИС', 'дубльгис'),
    ('Циан', 'Циан', 'циан'),
    ('Циан', 'CIAN', 'cian'),
    ('Lamoda', 'Lamoda', 'lamoda'),
    ('Lamoda', 'Ламода', 'ламода'),
    ('Lamoda', 'Lamoda Tech', 'lamoda tech'),
    ('Самокат Тех', 'Самокат Тех', 'самокат тех'),
    ('Самокат Тех', 'Samokat.tech', 'samokat tech'),
    ('Самокат Тех', 'Самокат', 'самокат'),
    ('ГК Астра', 'ГК Астра', 'гк астра'),
    ('ГК Астра', 'Astra Linux', 'astra linux'),
    ('ГК Астра', 'РусБИТех-Астра', 'русбитех астра'),
    ('Т1', 'Т1', 'т1'),
    ('Т1', 'Иннотех', 'иннотех'),
    ('Т1', 'ГК Т1', 'гк т1'),
    ('HeadHunter', 'HeadHunter', 'headhunter'),
    ('HeadHunter', 'hh.ru', 'hh ru'),
    ('Райффайзенбанк', 'Райффайзенбанк', 'райффайзенбанк'),
    ('Райффайзенбанк', 'Raiffeisenbank', 'raiffeisenbank'),
    ('МегаФон', 'МегаФон', 'мегафон'),
    ('МегаФон', 'MegaFon', 'megafon'),
    ('Билайн', 'Билайн', 'билайн'),
    ('Билайн', 'ВымпелКом', 'вымпелком'),
    ('Купер', 'Купер', 'купер'),
    ('Купер', 'СберМаркет', 'сбермаркет'),
    ('Совкомбанк Технологии', 'Совкомбанк Технологии', 'совкомбанк технологии'),
    ('М.Видео-Эльдорадо', 'М.Видео-Эльдорадо', 'м видео эльдорадо'),
    ('Ростелеком', 'Ростелеком', 'ростелеком'),
    ('Ростелеком', 'РТК ИТ', 'ртк ит')
ON CONFLICT (alias_name) DO NOTHING;

-- 5. Unified vacancies table
CREATE TABLE IF NOT EXISTS vacancies (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    canonical_key TEXT NOT NULL UNIQUE,
    company_canonical TEXT NOT NULL DEFAULT '',
    company_raw TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL,
    normalized_title TEXT NOT NULL DEFAULT '',
    description_text TEXT NOT NULL DEFAULT '',
    skills_json JSONB NOT NULL DEFAULT '[]'::jsonb,
    salary_from INT,
    salary_to INT,
    salary_currency TEXT,
    salary_gross BOOLEAN,
    city TEXT,
    work_format TEXT,
    experience_level TEXT,
    primary_source TEXT NOT NULL DEFAULT 'hh',
    primary_url TEXT,
    hh_vacancy_id TEXT,
    has_test BOOLEAN NOT NULL DEFAULT FALSE,
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    repost_count INT NOT NULL DEFAULT 0,
    status TEXT NOT NULL DEFAULT 'new',
    prescore REAL,
    search_tsv TSVECTOR GENERATED ALWAYS AS (
        setweight(to_tsvector('russian', coalesce(title, '')), 'A') ||
        setweight(to_tsvector('english', coalesce(title, '')), 'A') ||
        setweight(to_tsvector('russian', coalesce(company_canonical, '')), 'B') ||
        setweight(to_tsvector('russian', coalesce(description_text, '')), 'C') ||
        setweight(to_tsvector('english', coalesce(description_text, '')), 'C')
    ) STORED,
    first_seen_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    last_seen_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_vacancies_search_tsv ON vacancies USING GIN (search_tsv);
CREATE INDEX IF NOT EXISTS idx_vacancies_normalized_title_trgm
    ON vacancies USING GIN (normalized_title gin_trgm_ops);
CREATE INDEX IF NOT EXISTS idx_vacancies_company_canonical_trgm
    ON vacancies USING GIN (company_canonical gin_trgm_ops);
CREATE UNIQUE INDEX IF NOT EXISTS idx_vacancies_hh_vacancy_id_unique
    ON vacancies (hh_vacancy_id)
    WHERE hh_vacancy_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_vacancies_status ON vacancies (status);
CREATE INDEX IF NOT EXISTS idx_vacancies_last_seen_at ON vacancies (last_seen_at DESC);
CREATE INDEX IF NOT EXISTS idx_vacancies_prescore ON vacancies (prescore DESC NULLS LAST);

DROP TRIGGER IF EXISTS trg_vacancies_updated_at ON vacancies;
CREATE TRIGGER trg_vacancies_updated_at
    BEFORE UPDATE ON vacancies
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

-- 6. Source links for deduplicated vacancies
CREATE TABLE IF NOT EXISTS vacancy_sources (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    vacancy_id UUID NOT NULL REFERENCES vacancies(id) ON DELETE CASCADE,
    source_name TEXT NOT NULL,
    external_id TEXT NOT NULL,
    url TEXT,
    raw_payload JSONB NOT NULL DEFAULT '{}'::jsonb,
    first_seen_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    last_seen_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (source_name, external_id)
);

CREATE INDEX IF NOT EXISTS idx_vacancy_sources_vacancy_id ON vacancy_sources (vacancy_id);

-- 7. LLM evaluations
CREATE TABLE IF NOT EXISTS evaluations (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    vacancy_id UUID NOT NULL UNIQUE REFERENCES vacancies(id) ON DELETE CASCADE,
    profile_id UUID REFERENCES profiles(id) ON DELETE SET NULL,
    model_used TEXT,
    provider_used TEXT,
    triage_score REAL,
    score REAL,
    archetype TEXT,
    recommendation TEXT,
    blocks_json JSONB NOT NULL DEFAULT '{}'::jsonb,
    gaps_json JSONB NOT NULL DEFAULT '[]'::jsonb,
    red_flags_json JSONB NOT NULL DEFAULT '[]'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_evaluations_score ON evaluations (score DESC NULLS LAST);
CREATE INDEX IF NOT EXISTS idx_evaluations_recommendation ON evaluations (recommendation);
CREATE INDEX IF NOT EXISTS idx_evaluations_profile_id ON evaluations (profile_id);

DROP TRIGGER IF EXISTS trg_evaluations_updated_at ON evaluations;
CREATE TRIGGER trg_evaluations_updated_at
    BEFORE UPDATE ON evaluations
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

-- 8. Tailored application materials
CREATE TABLE IF NOT EXISTS materials (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    vacancy_id UUID NOT NULL REFERENCES vacancies(id) ON DELETE CASCADE,
    cover_letter TEXT,
    tailored_cv_json JSONB,
    tailored_cv_md TEXT,
    pdf_path TEXT,
    latex_path TEXT,
    test_answers_json JSONB,
    fact_gate_passed BOOLEAN NOT NULL DEFAULT FALSE,
    fact_gate_report JSONB,
    ats_score REAL,
    hm_audit_json JSONB,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_materials_vacancy_id ON materials (vacancy_id);

DROP TRIGGER IF EXISTS trg_materials_updated_at ON materials;
CREATE TRIGGER trg_materials_updated_at
    BEFORE UPDATE ON materials
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

-- 9. Auto-apply / manual-apply queue
CREATE TABLE IF NOT EXISTS apply_queue (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    vacancy_id UUID NOT NULL REFERENCES vacancies(id) ON DELETE CASCADE,
    hh_account_id UUID REFERENCES hh_accounts(id) ON DELETE SET NULL,
    resume_id TEXT,
    mode TEXT NOT NULL DEFAULT 'auto',
    status TEXT NOT NULL DEFAULT 'pending',
    cover_letter TEXT,
    attempts INT NOT NULL DEFAULT 0,
    last_error TEXT,
    scheduled_at TIMESTAMPTZ,
    applied_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_apply_queue_status ON apply_queue (status);
CREATE INDEX IF NOT EXISTS idx_apply_queue_account_status ON apply_queue (hh_account_id, status);
CREATE INDEX IF NOT EXISTS idx_apply_queue_vacancy_id ON apply_queue (vacancy_id);
CREATE INDEX IF NOT EXISTS idx_apply_queue_scheduled_at ON apply_queue (scheduled_at);

DROP TRIGGER IF EXISTS trg_apply_queue_updated_at ON apply_queue;
CREATE TRIGGER trg_apply_queue_updated_at
    BEFORE UPDATE ON apply_queue
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

-- 10. Interview prep, mocks & debriefs
CREATE TABLE IF NOT EXISTS interviews (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    vacancy_id UUID NOT NULL REFERENCES vacancies(id) ON DELETE CASCADE,
    stage TEXT NOT NULL DEFAULT 'screening',
    scheduled_at TIMESTAMPTZ,
    prep_plan_md TEXT,
    mock_transcript_json JSONB,
    debrief_md TEXT,
    star_stories_json JSONB,
    red_flags_json JSONB,
    offer_audit_json JSONB,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_interviews_vacancy_id ON interviews (vacancy_id);
CREATE INDEX IF NOT EXISTS idx_interviews_scheduled_at ON interviews (scheduled_at);

DROP TRIGGER IF EXISTS trg_interviews_updated_at ON interviews;
CREATE TRIGGER trg_interviews_updated_at
    BEFORE UPDATE ON interviews
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

-- 11. Application outcomes & history
CREATE TABLE IF NOT EXISTS outcomes (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    vacancy_id UUID NOT NULL REFERENCES vacancies(id) ON DELETE CASCADE,
    status TEXT NOT NULL,
    response_at TIMESTAMPTZ,
    rejection_reason TEXT,
    notes TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_outcomes_vacancy_id ON outcomes (vacancy_id);
CREATE INDEX IF NOT EXISTS idx_outcomes_status ON outcomes (status);

DROP TRIGGER IF EXISTS trg_outcomes_updated_at ON outcomes;
CREATE TRIGGER trg_outcomes_updated_at
    BEFORE UPDATE ON outcomes
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

-- 12. Follow-ups tracker
CREATE TABLE IF NOT EXISTS followups (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    vacancy_id UUID NOT NULL REFERENCES vacancies(id) ON DELETE CASCADE,
    due_at TIMESTAMPTZ NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    draft_message TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_followups_status_due ON followups (status, due_at);
CREATE INDEX IF NOT EXISTS idx_followups_vacancy_id ON followups (vacancy_id);

DROP TRIGGER IF EXISTS trg_followups_updated_at ON followups;
CREATE TRIGGER trg_followups_updated_at
    BEFORE UPDATE ON followups
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

-- 13. Ingestion sources health & run metrics
CREATE TABLE IF NOT EXISTS sources_health (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    source_name TEXT NOT NULL UNIQUE,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    schedule_cron TEXT,
    last_run_at TIMESTAMPTZ,
    last_status TEXT,
    collected_count INT NOT NULL DEFAULT 0,
    new_count INT NOT NULL DEFAULT 0,
    duplicate_count INT NOT NULL DEFAULT 0,
    duration_ms INT,
    last_error TEXT,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

DROP TRIGGER IF EXISTS trg_sources_health_updated_at ON sources_health;
CREATE TRIGGER trg_sources_health_updated_at
    BEFORE UPDATE ON sources_health
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();
