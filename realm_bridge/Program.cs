using System.Reflection;
using System.Text.Json;
using Realms;

if (args.Length < 3)
{
    Console.Error.WriteLine("Usage:");
    Console.Error.WriteLine("  RealmBridge export-snapshot <realmPath> <outDir> [userId]");
    Console.Error.WriteLine("  RealmBridge list-skins <realmPath> <outJsonPath>");
    Console.Error.WriteLine("  RealmBridge upsert-collection <realmPath> <collectionName> <md5sJsonPath>");
    return 1;
}

string cmd = args[0];
string realmPath = args[1];

static ulong GetExactSchemaVersion(string path)
{
    var cfg = new RealmConfiguration(path) { IsReadOnly = true, IsDynamic = true };
    using var r = Realm.GetInstance(cfg);
    object? sh = null;
    foreach (var fld in typeof(Realm).GetFields(BindingFlags.Instance | BindingFlags.NonPublic | BindingFlags.Public))
    {
        if (fld.Name.Contains("Handle", StringComparison.OrdinalIgnoreCase) || fld.Name.Contains("Shared", StringComparison.OrdinalIgnoreCase))
        {
            sh = fld.GetValue(r);
            if (sh != null) break;
        }
    }
    if (sh == null)
    {
        var prop = typeof(Realm).GetProperty("SharedRealmHandle", BindingFlags.Instance | BindingFlags.NonPublic | BindingFlags.Public);
        sh = prop?.GetValue(r);
    }
    if (sh != null)
    {
        var m = sh.GetType().GetMethod("GetSchemaVersion", BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic);
        if (m != null)
            return (ulong)m.Invoke(sh, null)!;
    }
    throw new Exception("Unable to detect stored Realm SchemaVersion");
}

if (cmd == "list-skins")
{
    string outJsonPath = args[2];
    var cfg = new RealmConfiguration(realmPath) { IsReadOnly = true, IsDynamic = true };
    using var realm = Realm.GetInstance(cfg);

    var skins = new List<Dictionary<string, object?>>();
    foreach (var sk in realm.DynamicApi.All("Skin"))
    {
        bool del = false;
        try { del = sk.DynamicApi.Get<bool>("DeletePending"); } catch { }
        if (del) continue;

        string id = "";
        try { id = sk.DynamicApi.Get<Guid>("ID").ToString(); } catch { }
        string name = sk.DynamicApi.Get<string>("Name") ?? "";
        string creator = sk.DynamicApi.Get<string>("Creator") ?? "";
        bool isProtected = false;
        try { isProtected = sk.DynamicApi.Get<bool>("Protected"); } catch { }

        var filesMap = new Dictionary<string, string>(StringComparer.OrdinalIgnoreCase);
        try
        {
            var flist = sk.DynamicApi.GetList<IRealmObjectBase>("Files");
            if (flist != null)
            {
                foreach (var fu in flist)
                {
                    string fn = (fu.DynamicApi.Get<string>("Filename") ?? "").Replace('\\', '/').Trim();
                    var fi = fu.DynamicApi.Get<IRealmObjectBase?>("File");
                    string? fh = fi?.DynamicApi.Get<string>("Hash");
                    if (!string.IsNullOrEmpty(fn) && !string.IsNullOrEmpty(fh))
                        filesMap[fn] = fh;
                }
            }
        }
        catch { }

        if (filesMap.Count == 0 && isProtected)
            continue;

        skins.Add(new Dictionary<string, object?>
        {
            ["id"] = id,
            ["name"] = name,
            ["creator"] = creator,
            ["filesCount"] = filesMap.Count,
            ["files"] = filesMap,
        });
    }

    File.WriteAllText(outJsonPath, JsonSerializer.Serialize(skins));
    Console.WriteLine($"Exported {skins.Count} skins");
    return 0;
}

if (cmd == "upsert-collection")
{
    if (args.Length < 4)
    {
        Console.Error.WriteLine("Missing md5sJsonPath");
        return 1;
    }
    string colName = args[2];
    string jsonPath = args[3];
    var md5List = JsonSerializer.Deserialize<List<string>>(File.ReadAllText(jsonPath))
        ?? throw new Exception("Invalid md5s JSON");

    ulong svBefore = GetExactSchemaVersion(realmPath);
    var cfg = new RealmConfiguration(realmPath)
    {
        IsReadOnly = false,
        IsDynamic = true,
        SchemaVersion = svBefore
    };

    string action = "created";
    using (var realm = Realm.GetInstance(cfg))
    {
        var now = DateTimeOffset.UtcNow;
        realm.Write(() =>
        {
            var existing = realm.DynamicApi.All("BeatmapCollection")
                .ToList()
                .FirstOrDefault(c => string.Equals(c.DynamicApi.Get<string>("Name"), colName, StringComparison.Ordinal));

            IRealmObjectBase target;
            if (existing != null)
            {
                target = existing;
                action = "updated";
                var hashes = target.DynamicApi.GetList<string>("BeatmapMD5Hashes");
                hashes.Clear();
                foreach (var m in md5List.Distinct())
                    hashes.Add(m);
                target.DynamicApi.Set("LastModified", now);
            }
            else
            {
                target = realm.DynamicApi.CreateObject("BeatmapCollection", Guid.NewGuid());
                target.DynamicApi.Set("Name", colName);
                target.DynamicApi.Set("LastModified", now);
                var hashes = target.DynamicApi.GetList<string>("BeatmapMD5Hashes");
                foreach (var m in md5List.Distinct())
                    hashes.Add(m);
            }
        });
    }

    ulong svAfter = GetExactSchemaVersion(realmPath);
    if (svBefore != svAfter)
    {
        Console.Error.WriteLine($"SchemaVersion mismatch: {svBefore} -> {svAfter}");
        return 2;
    }
    Console.WriteLine($"Collection '{colName}' {action} with {md5List.Distinct().Count()} maps (SchemaVersion={svAfter})");
    return 0;
}

string outDir = args[2];
int filterUserId = args.Length >= 4 && int.TryParse(args[3], out var uid) ? uid : 0;

if (cmd == "export-snapshot")
{
    Directory.CreateDirectory(outDir);

    var config = new RealmConfiguration(realmPath)
    {
        IsReadOnly = true,
        IsDynamic = true
    };

    using var realm = Realm.GetInstance(config);

    // 1. Export active beatmaps
    var beatmaps = new List<Dictionary<string, object?>>();
    foreach (var bm in realm.DynamicApi.All("Beatmap"))
    {
        var bmSet = bm.DynamicApi.Get<IRealmObjectBase?>("BeatmapSet");
        if (bmSet != null && bmSet.DynamicApi.Get<bool>("DeletePending"))
            continue;

        var rs = bm.DynamicApi.Get<IRealmObjectBase?>("Ruleset");
        string ruleset = rs?.DynamicApi.Get<string>("ShortName") ?? "osu";
        if (ruleset != "osu")
            continue;

        var diff = bm.DynamicApi.Get<IRealmObjectBase?>("Difficulty");
        var meta = bm.DynamicApi.Get<IRealmObjectBase?>("Metadata");
        var author = meta?.DynamicApi.Get<IRealmObjectBase?>("Author");

        var userTags = new List<string>();
        try
        {
            var ut = meta?.DynamicApi.GetList<string>("UserTags");
            if (ut != null) userTags.AddRange(ut);
        }
        catch { }

        string bgFile = meta?.DynamicApi.Get<string>("BackgroundFile") ?? "";
        string audioFile = meta?.DynamicApi.Get<string>("AudioFile") ?? "";
        string? bgHash = null;
        string? audioHash = null;
        if ((!string.IsNullOrEmpty(bgFile) || !string.IsNullOrEmpty(audioFile)) && bmSet != null)
        {
            string normBg = bgFile.Replace('\\', '/').Trim();
            string normAudio = audioFile.Replace('\\', '/').Trim();
            try
            {
                var setFiles = bmSet.DynamicApi.GetList<IRealmObjectBase>("Files");
                if (setFiles != null)
                {
                    foreach (var fu in setFiles)
                    {
                        string fn = (fu.DynamicApi.Get<string>("Filename") ?? "").Replace('\\', '/').Trim();
                        if (bgHash == null && !string.IsNullOrEmpty(normBg) && fn.Equals(normBg, StringComparison.OrdinalIgnoreCase))
                        {
                            var fi = fu.DynamicApi.Get<IRealmObjectBase?>("File");
                            bgHash = fi?.DynamicApi.Get<string>("Hash");
                        }
                        if (audioHash == null && !string.IsNullOrEmpty(normAudio) && fn.Equals(normAudio, StringComparison.OrdinalIgnoreCase))
                        {
                            var fi = fu.DynamicApi.Get<IRealmObjectBase?>("File");
                            audioHash = fi?.DynamicApi.Get<string>("Hash");
                        }
                        if ((bgHash != null || string.IsNullOrEmpty(normBg)) && (audioHash != null || string.IsNullOrEmpty(normAudio)))
                            break;
                    }
                }
            }
            catch { }
        }

        int statusInt = -3;
        try { statusInt = bm.DynamicApi.Get<int>("Status"); }
        catch
        {
            try { statusInt = bm.DynamicApi.Get<int>("StatusInt"); }
            catch
            {
                try { statusInt = bmSet?.DynamicApi.Get<int>("Status") ?? -3; }
                catch
                {
                    try { statusInt = bmSet?.DynamicApi.Get<int>("StatusInt") ?? -3; } catch { }
                }
            }
        }

        beatmaps.Add(new Dictionary<string, object?>
        {
            ["md5"] = bm.DynamicApi.Get<string>("MD5Hash") ?? "",
            ["hash"] = bm.DynamicApi.Get<string>("Hash") ?? "",
            ["bgHash"] = bgHash ?? "",
            ["audioHash"] = audioHash ?? "",
            ["onlineId"] = bm.DynamicApi.Get<int>("OnlineID"),
            ["setOnlineId"] = bmSet?.DynamicApi.Get<int>("OnlineID") ?? -1,
            ["status"] = statusInt,
            ["diffName"] = bm.DynamicApi.Get<string>("DifficultyName") ?? "",
            ["starRating"] = Math.Round(bm.DynamicApi.Get<double>("StarRating"), 4),
            ["bpm"] = Math.Round(bm.DynamicApi.Get<double>("BPM"), 2),
            ["lengthMs"] = Math.Round(bm.DynamicApi.Get<double>("Length"), 1),
            ["totalObjects"] = bm.DynamicApi.Get<int>("TotalObjectCount"),
            ["ar"] = Math.Round(diff?.DynamicApi.Get<float>("ApproachRate") ?? 0, 2),
            ["cs"] = Math.Round(diff?.DynamicApi.Get<float>("CircleSize") ?? 0, 2),
            ["od"] = Math.Round(diff?.DynamicApi.Get<float>("OverallDifficulty") ?? 0, 2),
            ["hp"] = Math.Round(diff?.DynamicApi.Get<float>("DrainRate") ?? 0, 2),
            ["sliderMult"] = Math.Round(diff?.DynamicApi.Get<double>("SliderMultiplier") ?? 1.4, 3),
            ["title"] = meta?.DynamicApi.Get<string>("Title") ?? "",
            ["artist"] = meta?.DynamicApi.Get<string>("Artist") ?? "",
            ["creator"] = author?.DynamicApi.Get<string>("Username") ?? "",
            ["userTags"] = userTags,
        });
    }

    // 2. Export collections
    var collections = new List<Dictionary<string, object?>>();
    foreach (var col in realm.DynamicApi.All("BeatmapCollection"))
    {
        string name = col.DynamicApi.Get<string>("Name") ?? "";
        var hashes = col.DynamicApi.GetList<string>("BeatmapMD5Hashes").ToList();
        collections.Add(new Dictionary<string, object?>
        {
            ["id"] = col.DynamicApi.Get<Guid>("ID").ToString(),
            ["name"] = name,
            ["md5s"] = hashes,
        });
    }

    // 3. Export scores (osu!std, optionally filtered by userId)
    var scores = new List<Dictionary<string, object?>>();
    foreach (var sc in realm.DynamicApi.All("Score"))
    {
        bool del = false;
        try { del = sc.DynamicApi.Get<bool>("DeletePending"); } catch { }
        if (del) continue;

        var rs = sc.DynamicApi.Get<IRealmObjectBase?>("Ruleset");
        string ruleset = rs?.DynamicApi.Get<string>("ShortName") ?? "osu";
        if (ruleset != "osu") continue;

        var user = sc.DynamicApi.Get<IRealmObjectBase?>("User");
        int userId = user?.DynamicApi.Get<int>("OnlineID") ?? 0;
        string username = user?.DynamicApi.Get<string>("Username") ?? "";
        if (filterUserId > 0 && userId != filterUserId) continue;

        var bm = sc.DynamicApi.Get<IRealmObjectBase?>("BeatmapInfo");
        string bmHash = sc.DynamicApi.Get<string>("BeatmapHash") ?? bm?.DynamicApi.Get<string>("Hash") ?? "";
        string bmMd5 = bm?.DynamicApi.Get<string>("MD5Hash") ?? "";
        int bmOnlineId = bm?.DynamicApi.Get<int>("OnlineID") ?? 0;

        double? pp = null;
        try { pp = sc.DynamicApi.Get<double?>("PP"); } catch { }
        double acc = sc.DynamicApi.Get<double>("Accuracy");
        int rank = sc.DynamicApi.Get<int>("Rank");
        int maxCombo = sc.DynamicApi.Get<int>("MaxCombo");
        int totalScore = sc.DynamicApi.Get<int>("TotalScore");
        string mods = sc.DynamicApi.Get<string>("Mods") ?? "";
        string stats = sc.DynamicApi.Get<string>("Statistics") ?? "";
        string maxStats = sc.DynamicApi.Get<string>("MaximumStatistics") ?? "";
        DateTimeOffset date = sc.DynamicApi.Get<DateTimeOffset>("Date");
        string scoreId = sc.DynamicApi.Get<Guid>("ID").ToString();
        string scoreHash = sc.DynamicApi.Get<string>("Hash") ?? "";
        bool isLegacy = false;
        try { isLegacy = sc.DynamicApi.Get<bool>("IsLegacyScore"); } catch { }

        string? replayHash = null;
        try
        {
            var files = sc.DynamicApi.GetList<IRealmObjectBase>("Files");
            if (files != null)
            {
                foreach (var fu in files)
                {
                    var fi = fu.DynamicApi.Get<IRealmObjectBase?>("File");
                    var fh = fi?.DynamicApi.Get<string>("Hash");
                    if (!string.IsNullOrEmpty(fh))
                    {
                        replayHash = fh;
                        break;
                    }
                }
            }
        }
        catch { }

        int pausesCount = 0;
        try
        {
            var plist = sc.DynamicApi.GetList<int>("Pauses");
            if (plist != null) pausesCount = plist.Count;
        }
        catch { }

        scores.Add(new Dictionary<string, object?>
        {
            ["scoreId"] = scoreId,
            ["scoreHash"] = scoreHash,
            ["userId"] = userId,
            ["username"] = username,
            ["bmHash"] = bmHash,
            ["bmMd5"] = bmMd5,
            ["bmOnlineId"] = bmOnlineId,
            ["date"] = date.ToString("O"),
            ["acc"] = Math.Round(acc, 6),
            ["pp"] = pp.HasValue ? Math.Round(pp.Value, 2) : null,
            ["rank"] = rank,
            ["maxCombo"] = maxCombo,
            ["totalScore"] = totalScore,
            ["mods"] = mods,
            ["stats"] = stats,
            ["maxStats"] = maxStats,
            ["isLegacy"] = isLegacy,
            ["replayHash"] = replayHash,
            ["pausesCount"] = pausesCount,
        });
    }

    File.WriteAllText(Path.Combine(outDir, "beatmaps.json"), JsonSerializer.Serialize(beatmaps));
    File.WriteAllText(Path.Combine(outDir, "collections.json"), JsonSerializer.Serialize(collections));
    File.WriteAllText(Path.Combine(outDir, "scores.json"), JsonSerializer.Serialize(scores));

    Console.WriteLine($"Exported beatmaps={beatmaps.Count}, collections={collections.Count}, scores={scores.Count}");
    return 0;
}

Console.Error.WriteLine($"Unknown command: {cmd}");
return 1;
