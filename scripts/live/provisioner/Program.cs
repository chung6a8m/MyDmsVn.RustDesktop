using System.Text.Json;
using System.Text.RegularExpressions;
using Microsoft.Data.SqlClient;
using MyDmsVn.Server.Application.Identity;
using MyDmsVn.Server.DbMigrator;
using MyDmsVn.Server.Infrastructure.Identity;
using MyDmsVn.Server.Infrastructure.Operations;

const string runtime = "rd_live_runtime";
const string migration = "rd_live_migration";
const string administrator = "rd_live_superuser";
const string writer = "rd_live_writer";
const string denied = "rd_live_denied";
var stage = "arguments";
try
{
    if (args.Length is < 4 or > 6 ||
        !Regex.IsMatch(args[0], @"\Ardlive-[0-9a-f]{12}\z") ||
        !ushort.TryParse(args[1], out var port) || port == 0)
        throw new InvalidOperationException();
    var hostName = args[0];
    var privateDir = Path.GetFullPath(args[2]);
    var sqlScripts = Path.Combine(Path.GetFullPath(args[3]), "deployment", "sql");
    var database = "RustDesktopFixture_" + hostName["rdlive-".Length..];
    if (args.Length >= 5 && args[4] == "stats")
    {
        stage = "read-only-oracle";
        var operationId = args.Length == 6 ? Guid.ParseExact(args[5], "D") : (Guid?)null;
        await FixtureOracle.PrintStatsAsync(privateDir, database, port, operationId);
        return 0;
    }
    var operatorAction = args.Length == 6 && args[4] == "certify-sales-no-dispatch";
    if (args.Length > 4 && (args.Length != 5 || args[4] != "prepare-oracle") && !operatorAction)
        throw new InvalidOperationException();
    var passwords = JsonSerializer.Deserialize<Dictionary<string, string>>(
        File.ReadAllText(Path.Combine(privateDir, "passwords.json")))!;
    foreach (var value in passwords.Values)
        if (!Regex.IsMatch(value, @"\A[A-Za-z0-9!]{40,72}\z")) throw new InvalidOperationException();

    var admin = new SqlConnectionStringBuilder
    {
        DataSource = $"tcp:127.0.0.1,{port}",
        InitialCatalog = "master",
        UserID = "sa",
        Password = passwords["sa"],
        Pooling = false,
        Encrypt = SqlConnectionEncryptOption.Mandatory,
        TrustServerCertificate = false,
        ServerCertificate = Path.Combine(privateDir, "sql-server-cert.pem"),
        ConnectTimeout = 3,
        ConnectRetryCount = 0,
        ApplicationName = "Rust Desktop Fixture Provisioner",
    };

    var maintenance = new SqlConnectionStringBuilder(admin.ConnectionString) { InitialCatalog = database };
    stage = "pinned-SQL-readiness";
    var ready = false;
    for (var attempt = 0; attempt < 20; attempt++)
    {
        try
        {
            await using var master = new SqlConnection(admin.ConnectionString);
            await master.OpenAsync();
            await using var probe = new SqlCommand(
                "SELECT LOWER(CONVERT(nvarchar(128),SERVERPROPERTY('MachineName')));", master);
            if ((string?)await probe.ExecuteScalarAsync() != hostName)
                throw new InvalidOperationException("SQL hostname mismatch.");
            ready = true;
            break;
        }
        catch (SqlException) when (attempt < 19) { await Task.Delay(1000); }
    }
    if (!ready) throw new InvalidOperationException();
    if (operatorAction)
    {
        stage = "isolated-sales-operator";
        await FixtureSalesOperator.CertifyNeverDispatchedAsync(maintenance, privateDir, args[5]);
        return 0;
    }
    if (args.Length == 5)
    {
        stage = "restricted-oracle-admission";
        await FixtureOracle.PrepareAsync(maintenance, privateDir);
        Console.WriteLine("Read-only oracle admitted for the owned fixture.");
        return 0;
    }

    stage = "fresh-database";
    await using (var master = new SqlConnection(admin.ConnectionString))
    {
        await master.OpenAsync();
        await Execute(master, $"IF DB_ID(N'{database}') IS NOT NULL THROW 51450, 'Existing database refused.', 1;");
        await Execute(master, $"CREATE DATABASE [{database}];");
        await Execute(master, $"CREATE LOGIN [{runtime}] WITH PASSWORD='{passwords["runtime"]}', CHECK_POLICY=ON;");
    }

    stage = "pinned-schema13-migration";
    var upgrade = new DatabaseMigrationRunner().MigrateWeb5(maintenance.ConnectionString);
    if (!upgrade.Successful)
    {
        if (upgrade.Error is SqlException error) throw error;
        throw new InvalidOperationException("Migration failed.");
    }
    if (upgrade.Scripts.Count() != 13 ||
        !(await new SqlWeb5SchemaCompatibilityChecker(maintenance.ConnectionString).CheckAsync(CancellationToken.None)).IsCompatible)
        throw new InvalidOperationException("Expected exactly 13 compatible migrations.");

    stage = "privileges-and-seed";
    Dictionary<string, int> ids;
    await using (var connection = new SqlConnection(maintenance.ConnectionString))
    {
        await connection.OpenAsync();
        await Execute(connection, $"CREATE USER [{runtime}] FOR LOGIN [{runtime}]; CREATE USER [{migration}] WITHOUT LOGIN;");
        foreach (var file in new[] { "Provision-MyDmsVnWebPrincipals.sql", "Provision-MyDmsVnDesktopApiGrants.sql" })
        {
            await Execute(connection, File.ReadAllText(Path.Combine(sqlScripts, file))
                .Replace("$(WebRuntimeUser)", runtime, StringComparison.Ordinal)
                .Replace("$(MigrationUser)", migration, StringComparison.Ordinal));
        }
        await using var transaction = connection.BeginTransaction();
        var administratorId = await InsertUser(connection, transaction, administrator, passwords["superuser"]);
        var writerId = await InsertUser(connection, transaction, writer, passwords["writer"]);
        var deniedId = await InsertUser(connection, transaction, denied, passwords["denied"]);
        await using (var command = new SqlCommand(
            "INSERT dbo.SystemSecuritySettings(Id,SuperuserUserId,BoundNormalizedUsername) VALUES(1,@id,@name);",
            connection, transaction))
        {
            command.Parameters.AddWithValue("@id", administratorId);
            command.Parameters.AddWithValue("@name", UsernameNormalizer.Normalize(administrator));
            await command.ExecuteNonQueryAsync();
        }
        var keys = new[]
        {
            "Inventory.GoodsReceipts.Read", "Inventory.GoodsReceipts.Write", "Inventory.GoodsReceipts.Post",
            "Inventory.Balances.Read", "Inventory.StockCard.Read",
            "Sales.Receipts.Read", "Sales.Receipts.Write", "Sales.Receipts.Post",
        }.Concat(new[] { "Products", "Warehouses", "Employees", "Customers" }
            .SelectMany(entity => new[] { $"Catalog.{entity}.Read", $"Catalog.{entity}.Write" }));
        foreach (var key in keys)
        {
            await using var command = new SqlCommand(
                "INSERT dbo.UserPermissions(UserId,PermissionKey,Granted) VALUES(@id,@key,1);", connection, transaction);
            command.Parameters.AddWithValue("@id", writerId);
            command.Parameters.AddWithValue("@key", key);
            await command.ExecuteNonQueryAsync();
        }
        ids = new Dictionary<string, int>
        {
            ["writerUserId"] = writerId,
            ["deniedUserId"] = deniedId,
            ["warehouseId"] = await Seed(connection, transaction, "Warehouses", "WarehouseId", "RD-WH", "Rust fixture warehouse"),
            ["secondWarehouseId"] = await Seed(connection, transaction, "Warehouses", "WarehouseId", "RD-WH-2", "Rust fixture second warehouse"),
            ["employeeId"] = await Seed(connection, transaction, "Employees", "EmployeeId", "RD-EMP", "Rust fixture employee"),
            ["customerId"] = await Seed(connection, transaction, "Customers", "CustomerId", "RD-CUST", "Rust fixture customer"),
            ["productId"] = await Seed(connection, transaction, "Products", "ProductId", "RD-PROD", "Rust fixture product", true),
        };
        await transaction.CommitAsync();
    }
    stage = "restricted-runtime-admission";
    var runtimeOptions = new SqlConnectionStringBuilder(maintenance.ConnectionString)
    {
        UserID = runtime,
        Password = passwords["runtime"],
        Pooling = true,
        ApplicationName = "Rust Desktop Live Test Host",
    };
    await new SqlWebRuntimePrincipalValidator(requireJournal: true, requireResolution: true, requireDesktopApi: true)
        .ValidateAsync(runtimeOptions.ConnectionString, CancellationToken.None);
    await new SqlSuperuserBindingValidator().ValidateAsync(runtimeOptions.ConnectionString, administrator, CancellationToken.None);
    stage = "restricted-oracle-admission";
    await FixtureOracle.PrepareAsync(maintenance, privateDir);
    stage = "private-output";
    File.WriteAllText(Path.Combine(privateDir, "runtime-connection.txt"), runtimeOptions.ConnectionString);
    File.WriteAllText(Path.Combine(privateDir, "seed-ids.json"), JsonSerializer.Serialize(ids));
    Console.WriteLine("Schema 13 (13/13 migrations), pinned SQL TLS, restricted Web runtime, read-only oracle and isolated fixture seeds verified.");
    return 0;
}
catch (Exception exception)
{
    var code = exception switch
    {
        SqlException sql => $"SQL.{sql.Number}:{sql.InnerException?.GetType().Name ?? "none"}",
        DesktopStartupException startup => startup.Code,
        _ => exception.GetType().Name,
    };
    Console.Error.WriteLine($"Fixture provisioning failed at {stage} ({code}).");
    return 1;
}

static async Task Execute(SqlConnection connection, string sql)
{
    await using var command = new SqlCommand(sql, connection) { CommandTimeout = 30 };
    await command.ExecuteNonQueryAsync();
}

static async Task<int> InsertUser(SqlConnection connection, SqlTransaction transaction, string username, string password)
{
    var hasher = new BcryptPasswordHasher();
    await using var command = new SqlCommand("""
        INSERT dbo.Users(Username,NormalizedUsername,DisplayName,Source,PasswordHash,PasswordSalt,PasswordAlgorithm,IsActive)
        OUTPUT INSERTED.UserId VALUES(@name,@normalized,@name,N'Local',@hash,N'',@algorithm,1);
        """, connection, transaction);
    command.Parameters.AddWithValue("@name", username);
    command.Parameters.AddWithValue("@normalized", UsernameNormalizer.Normalize(username));
    command.Parameters.AddWithValue("@hash", hasher.Hash(password));
    command.Parameters.AddWithValue("@algorithm", hasher.Algorithm);
    return Convert.ToInt32(await command.ExecuteScalarAsync());
}

static async Task<int> Seed(SqlConnection connection, SqlTransaction transaction,
    string table, string key, string code, string name, bool product = false)
{
    var values = product ? "(Code,Name,Unit)" : "(Code,Name)";
    var row = product ? "(@code,@name,N'EA')" : "(@code,@name)";
    await using var command = new SqlCommand(
        $"INSERT dbo.[{table}]{values} OUTPUT INSERTED.[{key}] VALUES{row};", connection, transaction);
    command.Parameters.AddWithValue("@code", code);
    command.Parameters.AddWithValue("@name", name);
    return Convert.ToInt32(await command.ExecuteScalarAsync());
}
