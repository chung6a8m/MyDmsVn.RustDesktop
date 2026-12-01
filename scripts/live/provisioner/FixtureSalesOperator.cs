using System.Data;
using System.Security.Cryptography;
using System.Text.Json;
using System.Text.RegularExpressions;
using Microsoft.Data.SqlClient;

internal static class FixtureSalesOperator
{
    internal static async Task CertifyNeverDispatchedAsync(
        SqlConnectionStringBuilder admittedAdmin, string directory, string input)
    {
        var identity = JsonSerializer.Deserialize<Identity>(input)
            ?? throw new InvalidOperationException("Missing Sales identity.");
        var expected = JsonSerializer.Deserialize<Dictionary<string, int>>(
            File.ReadAllText(Path.Combine(directory, "seed-ids.json")))!;
        if (identity.Actor != expected["writerUserId"] || identity.Epoch == Guid.Empty ||
            identity.Operation.ToString("D")[14] != '4' ||
            !Regex.IsMatch(identity.Hash, @"\A[0-9a-f]{64}\z"))
            throw new InvalidOperationException("Sales identity failed fixture admission.");
        var op = "rd_live_operator_" + Convert.ToHexString(RandomNumberGenerator.GetBytes(5));
        var password = "Rd1!" + Convert.ToHexString(RandomNumberGenerator.GetBytes(24));
        await using (var admin = new SqlConnection(admittedAdmin.ConnectionString))
        {
            await admin.OpenAsync();
            await using var provision = new SqlCommand($"""
                SET XACT_ABORT ON;
                BEGIN TRANSACTION;
                CREATE LOGIN [{op}] WITH PASSWORD='{password}', CHECK_POLICY=ON;
                CREATE USER [{op}] FOR LOGIN [{op}];
                ALTER ROLE MyDmsVnWebOperationOperatorRole ADD MEMBER [{op}];
                COMMIT TRANSACTION;
                """, admin);
            await provision.ExecuteNonQueryAsync();
        }
        var options = new SqlConnectionStringBuilder(admittedAdmin.ConnectionString)
        {
            UserID = op, Password = password, ApplicationName = "Rust Desktop Sales Fixture Operator",
        };
        var decision = Guid.NewGuid();
        var caseId = "RD06-NoDispatch-" + identity.Operation.ToString("N");
        await using (var connection = new SqlConnection(options.ConnectionString))
        {
            await connection.OpenAsync();
            await using var probe = new SqlCommand("""
                SELECT CASE WHEN ISNULL(IS_SRVROLEMEMBER('sysadmin'),0)=0
                  AND ISNULL(IS_ROLEMEMBER('MyDmsVnWebOperationOperatorRole'),0)=1
                  AND ISNULL(HAS_PERMS_BY_NAME(DB_NAME(),'DATABASE','CONTROL'),0)=0
                  AND ISNULL(HAS_PERMS_BY_NAME('dbo.WebOperationJournal','OBJECT','INSERT'),0)=0
                THEN 1 ELSE 0 END;
                """, connection);
            if (Convert.ToInt32(await probe.ExecuteScalarAsync()) != 1)
                throw new InvalidOperationException("Operator privilege check failed.");
            await using var transaction = connection.BeginTransaction();
            var prior = await InspectAsync(connection, transaction, identity);
            if (prior != ("INDETERMINATE", null, null))
                throw new InvalidOperationException("Original Sales execution is already observed.");
            await using var record = Command(connection, transaction, identity, "dbo.RecordWebOperationNotExecuted");
            record.Parameters.Add("@kind", SqlDbType.TinyInt).Value = 1;
            record.Parameters.Add("@target", SqlDbType.BigInt).Value = DBNull.Value;
            record.Parameters.Add("@decision", SqlDbType.UniqueIdentifier).Value = decision;
            record.Parameters.Add("@case", SqlDbType.VarChar, 128).Value = caseId;
            record.Parameters.Add("@reason", SqlDbType.VarChar, 64).Value = "DISPATCH_SUPPRESSED";
            record.Parameters.Add("@evidence", SqlDbType.VarChar, 256).Value = $"RD06/ReservedWithoutDispatch/{identity.Operation:D}";
            await record.ExecuteNonQueryAsync();
            await transaction.CommitAsync();
        }
        await using var independent = new SqlConnection(options.ConnectionString);
        await independent.OpenAsync();
        await using var read = independent.BeginTransaction();
        if (await InspectAsync(independent, read, identity) != ("CANCELLED", decision, caseId))
            throw new InvalidOperationException("Independent operator read did not confirm the decision.");
        await read.CommitAsync();
        Console.WriteLine($"Certified Sales.Create {identity.Operation:D} independently as {caseId}.");
    }

    private static async Task<(string, Guid?, string?)> InspectAsync(
        SqlConnection connection, SqlTransaction transaction, Identity identity)
    {
        await using var command = Command(connection, transaction, identity, "dbo.InspectWebOperationResolution");
        await using var reader = await command.ExecuteReaderAsync();
        if (!await reader.ReadAsync()) throw new InvalidOperationException("No operator disposition.");
        return (reader.GetString(reader.GetOrdinal("Disposition")),
            reader["DecisionId"] is Guid decision ? decision : null,
            reader["CaseId"] as string);
    }

    private static SqlCommand Command(SqlConnection connection, SqlTransaction transaction, Identity identity, string name)
    {
        var command = new SqlCommand(name, connection, transaction) { CommandType = CommandType.StoredProcedure };
        command.Parameters.Add("@epoch", SqlDbType.UniqueIdentifier).Value = identity.Epoch;
        command.Parameters.Add("@actor", SqlDbType.Int).Value = identity.Actor;
        command.Parameters.Add("@operation", SqlDbType.UniqueIdentifier).Value = identity.Operation;
        command.Parameters.Add("@hash", SqlDbType.VarBinary, 32).Value = Convert.FromHexString(identity.Hash);
        return command;
    }

    private sealed record Identity(Guid Epoch, int Actor, Guid Operation, string Hash);
}
